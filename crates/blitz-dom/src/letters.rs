//! MyBRIR: the fonts that the page brings along and the few of macOS's that it names. To list all of macOS's fonts took 0.2 s of each start
//! and 1.5 MB, and a fallback was looked up for each script at once, though hardly any page has a letter that our own do not have. Now all
//! that is done when the first such letter comes, as in the name of a track.

use std::sync::OnceLock;

use parley::FontContext;
use parley::fontique::{Blob, Collection, CollectionOptions, FallbackKey, GenericFamily, Script, SourceCache};

struct Own {
    page: Vec<Blob<u8>>,
    /// What the page's styles call the system's font, and others by their names.
    system: Vec<Blob<u8>>,
    named: Vec<Blob<u8>>,
    /// A bit for each letter of the first plane that the page's fonts have.
    letters: Vec<u64>,
}

static OWN: OnceLock<Own> = OnceLock::new();

/// Once, before any page is made.
pub fn set(page: Vec<Blob<u8>>, system: Vec<Blob<u8>>, named: Vec<Blob<u8>>, has: impl Iterator<Item = u32>) {
    let mut letters = vec![0u64; 1024];
    has.filter(|c| *c < 0x10000).for_each(|c| letters[c as usize / 64] |= 1 << (c % 64));
    let _ = OWN.set(Own { page, system, named, letters });
}

/// The page's fonts, with all of macOS's or only those that were named. `MYBRIR_ALL_FONTS=1`: always all, to compare.
pub fn context(all: bool) -> FontContext {
    let all = all || std::env::var_os("MYBRIR_ALL_FONTS").is_some();
    let Some(own) = OWN.get() else { return FontContext::new() };
    let mut c = FontContext {
        collection: Collection::new(CollectionOptions { shared: false, system_fonts: all }),
        source_cache: SourceCache::default(),
    };
    let register = |c: &mut FontContext, all: &[Blob<u8>]| -> Vec<_> {
        all.iter().flat_map(|f| c.collection.register_fonts(f.clone(), None)).map(|(id, _)| id).collect()
    };
    let page = register(&mut c, &own.page);
    if !all {
        let system = register(&mut c, &own.system);
        c.collection.append_generic_families(GenericFamily::SystemUi, system.into_iter());
        register(&mut c, &own.named);
        for script in [*b"Latn", *b"Zyyy", *b"Zinh", *b"Grek", *b"Cyrl"] {
            c.collection.set_fallbacks(FallbackKey::new(Script::from_bytes(script), None), page.iter().copied());
        }
    }
    c
}

/// Whether the page's fonts have all letters of a text. What draws nothing by itself counts as there.
pub fn known(text: &str) -> bool {
    text.is_ascii() || OWN.get().is_none_or(|own| text.chars().all(|c| {
        let n = c as u32;
        matches!(n, 0..=0x7f | 0x200b..=0x200f | 0x2028..=0x202f | 0x2060..=0x2064 | 0xfe00..=0xfe0f | 0xfeff) || n < 0x10000 && own.letters[n as usize / 64] >> (n % 64) & 1 == 1
    }))
}
