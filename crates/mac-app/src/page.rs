//! The page: the web app's HTML and CSS, styled and laid out by `blitz-dom`.

use std::{path::PathBuf, sync::{Arc, Once}};

use blitz_dom::{BaseDocument, DocumentConfig, FontContext};
use blitz_html::HtmlDocument;
use blitz_traits::{net::{NetHandler, NetProvider, Request}, shell::{ColorScheme, Viewport}};

/// Serves the page's files from a folder; nothing is ever loaded from the network.
struct Folder(PathBuf);

impl NetProvider for Folder {
    fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        if let Some(data) = url.strip_prefix("data:") {
            let (kind, body) = data.split_once(',').unwrap_or(("", data));
            let bytes = if kind.ends_with(";base64") { None } else { Some(unescaped(body)) };
            return match bytes {
                Some(b) => handler.bytes(url.clone(), b.into()),
                None => handler.error(url.clone(), "base64 is not used here".into()),
            };
        }
        if url.starts_with("blob:") {
            // A file that the page has in memory: covers. In a list of tracks (`#small`) with 34 pixels a side, 55 on the screen.
            let (name, most) = url.strip_suffix("#small").map_or((&*url, 512.0), |n| (n, 128.0));
            let file = webish::dom::window().call(" blobs", &[name.into()]).ok();
            let made = file.as_ref().and_then(|f| f.host_ref::<webish::files::File>()).ok_or("no such file").and_then(|f| smaller(f.bytes(), most).ok_or("no picture that macOS can read"));
            return match made {
                Ok(b) => handler.bytes(url, b.into()),
                Err(e) => handler.error(url, e.into()),
            };
        }
        // An app's own picture, by its bundle ID: 20 pixels a side, 32 on the screen.
        if let Some(id) = url.strip_prefix("icon:") {
            return match icon(id, 40.0) {
                Some(b) => handler.bytes(url, b.into()),
                None => handler.error(url, "macOS has no picture for it".into()),
            };
        }
        let path = self.0.join(request.url.path().trim_start_matches('/'));
        match std::fs::read(&path) {
            Ok(b) => handler.bytes(url, b.into()),
            Err(e) => handler.error(url, format!("{}: {e}", path.display())),
        }
    }
}

/// Covers can have thousands of pixels a side, and all of them would be kept: no more than are shown, as a PNG.
fn smaller(bytes: &[u8], most: f64) -> Option<Vec<u8>> {
    objc2::rc::autoreleasepool(|_| {
        let image = objc2_app_kit::NSBitmapImageRep::imageRepWithData(&objc2_foundation::NSData::with_bytes(bytes))?.CGImage()?;
        png(&image, most)
    })
}

/// The picture of an app; of one that is not known the one of apps in general.
fn icon(id: &str, side: f64) -> Option<Vec<u8>> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    objc2::rc::autoreleasepool(|_| {
        let all = NSWorkspace::sharedWorkspace();
        let image = match all.URLForApplicationWithBundleIdentifier(&NSString::from_str(id)).and_then(|u| u.path()) {
            Some(path) => all.iconForFile(&path),
            // A program without an app, such as the one for macOS's own sounds.
            #[allow(deprecated)]
            None => all.iconForFileType(&NSString::from_str("app")),
        };
        let mut place = NSRect { origin: NSPoint::ZERO, size: NSSize { width: side, height: side } };
        // SAFETY: the place is ours; neither a context nor hints are given.
        let image = unsafe { image.CGImageForProposedRect_context_hints(&mut place, None, None) }?;
        png(&image, side)
    })
}

/// With no more pixels a side than these.
fn png(image: &objc2_core_graphics::CGImage, most: f64) -> Option<Vec<u8>> {
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::*;
    objc2::rc::autoreleasepool(|_| {
        let (w, h) = (CGImage::width(Some(image)) as f64, CGImage::height(Some(image)) as f64);
        let k = (most / w.max(h)).min(1.0);
        let (w, h) = ((w * k).round().max(1.0), (h * k).round().max(1.0));
        // SAFETY: the context has memory of its own; the name is a constant of the framework.
        let small = unsafe {
            let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB));
            let c = CGBitmapContextCreate(std::ptr::null_mut(), w as usize, h as usize, 8, 0, space.as_deref(), CGImageAlphaInfo::PremultipliedLast.0)?;
            CGContext::set_interpolation_quality(Some(&c), CGInterpolationQuality::High);
            CGContext::draw_image(Some(&c), CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: w, height: h } }, Some(image));
            CGBitmapContextCreateImage(Some(&c))?
        };
        let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &small);
        // SAFETY: no properties are given.
        Some(unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &objc2_foundation::NSDictionary::new()) }?.to_vec())
    })
}

/// `pixels`: red, green, blue, alpha.
pub fn write_png(path: &str, w: usize, h: usize, pixels: &[u8]) {
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    use objc2_core_graphics::*;
    let mut own = pixels.to_vec();
    // SAFETY: the memory is as large as said, and outlives the context.
    let image = unsafe {
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB));
        CGBitmapContextCreate(own.as_mut_ptr().cast(), w, h, 8, 4 * w, space.as_deref(), CGImageAlphaInfo::PremultipliedLast.0).and_then(|c| CGBitmapContextCreateImage(Some(&c)))
    };
    let Some(image) = image else { return };
    let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &image);
    // SAFETY: no properties are given.
    if let Some(png) = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &objc2_foundation::NSDictionary::new()) } {
        let _ = std::fs::write(path, png.to_vec());
    }
}

fn unescaped(s: &str) -> Vec<u8> {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        let code = (b[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(code.unwrap_or(b[i]));
        i += if code.is_some() { 3 } else { 1 };
    }
    out
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Size {
    /// CSS pixels.
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    pub dark: bool,
}

impl Size {
    pub fn viewport(self) -> Viewport {
        let scheme = if self.dark { ColorScheme::Dark } else { ColorScheme::Light };
        Viewport::new((self.width * self.scale).round() as u32, (self.height * self.scale).round() as u32, self.scale as f32, scheme)
    }
}

/// The name of an attribute.
pub fn name(s: &str) -> blitz_dom::QualName {
    blitz_dom::QualName::new(None, blitz_dom::ns!(), s.into())
}

pub type Font = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// The page's fonts of a folder, mapped: macOS can take their memory back.
pub fn fonts(folder: &str) -> std::io::Result<Vec<Font>> {
    ["regular", "bold"].iter().map(|n| {
        let file = std::fs::File::open(format!("{folder}/meslo-{n}.ttf"))?;
        // SAFETY: a part of the app, which nobody writes to while it runs.
        Ok(Arc::new(unsafe { memmap2::Mmap::map(&file)? }) as Font)
    }).collect()
}

/// `html` with its styles inside. `folder` has the pictures it names, `fonts` are TTF files.
pub fn load(html: &str, folder: PathBuf, fonts: Vec<Font>, size: Size) -> BaseDocument {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // The page's rules use both; `blitz-dom` leaves them off.
        style_config::set_pref!("layout.css.has-selector.enabled", true);
        style_config::set_pref!("layout.css.nth-child-of.enabled", true);
    });
    let mut context = FontContext::new();
    for font in fonts {
        context.collection.register_fonts(peniko::Blob::new(font), None);
    }
    webish::canvas::set_fonts(context.clone());
    let config = DocumentConfig {
        viewport: Some(size.viewport()),
        base_url: Some("http://app/index.html".into()),
        net_provider: Some(Arc::new(Folder(folder))),
        font_ctx: Some(context),
        // For `innerHTML`.
        html_parser_provider: Some(Arc::new(blitz_html::HtmlProvider)),
        ..Default::default()
    };
    let mut doc = HtmlDocument::from_html(html, config).into_inner();
    // Pictures arrive as messages.
    for _ in 0..2 {
        doc.handle_messages();
        doc.resolve_frame(Default::default());
    }
    // The sheets are read: their text, 0.25 MB, is not needed any more.
    doc.forget_style_text();
    doc
}
