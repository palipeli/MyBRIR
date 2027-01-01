//! MyBRIR: what an element drew in the last frame is taken over while nothing that it is drawn from is another one now, and moved if the
//! element has moved. Compared are the things themselves (style, size, text, scroll position, state), not whether somebody said that they
//! had changed. The children are always looked at: only what an element draws by itself is kept, before them and after them. To record the
//! whole page anew for a button that fades, or a list that is scrolled, was most of what such a frame cost.

use std::{
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
    ops::Range,
    sync::Arc,
};

use anyrender::{PaintScene, Scene};
use blitz_dom::node::{ImageData, SpecialElementData};
use blitz_dom::{ElementData, Node, NodeId, local_name};
use kurbo::{Affine, Insets, Rect, Vec2};
use style::{properties::ComputedValues, servo_arc::Arc as StyleArc};

/// A scene that can take over commands of the frame before.
pub trait Again: PaintScene {
    /// Commands so far.
    fn count(&self) -> usize;
    /// Takes over these commands of the last frame, moved by so many device pixels.
    fn again(&mut self, from: Range<usize>, by: Vec2);
    /// These are the content of something that can be scrolled, from its clip to the end of that, how far it is scrolled, and how far beyond
    /// its edges the content is there as well.
    fn scrolled(&mut self, _node: NodeId, _content: Range<usize>, _by: Vec2, _further: Insets) {}
}

/// Nothing is known of a last frame.
impl Again for Scene {
    fn count(&self) -> usize {
        self.commands.len()
    }
    fn again(&mut self, _: Range<usize>, _: Vec2) {
        unreachable!("a plain scene has no last frame")
    }
}

/// For numbers that are as good as random already, or nearly so.
#[derive(Default)]
pub(crate) struct Sum(u64);

impl Sum {
    pub(crate) fn add(&mut self, x: u64) {
        self.0 = (self.0.rotate_left(23) ^ x).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    fn numbers<const N: usize>(&mut self, all: [f32; N]) {
        all.into_iter().for_each(|x| self.add(x.to_bits() as u64));
    }
    fn text(&mut self, s: &str) {
        s.as_bytes().chunks(8).for_each(|c| {
            let mut b = [0; 8];
            b[..c.len()].copy_from_slice(c);
            self.add(u64::from_le_bytes(b));
        });
        self.add(s.len() as u64 + (1 << 40));
    }
}

impl Hasher for Sum {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|b| self.add(*b as u64));
    }
    fn write_u64(&mut self, x: u64) {
        self.add(x);
    }
}

/// An object whose address is part of a sum: held, so that no other one can take its place meanwhile.
#[allow(dead_code)]
enum Held {
    Style(StyleArc<ComputedValues>),
    Svg(Arc<anyrender_svg::usvg::Tree>),
}

/// What an element draws by itself is drawn from this.
pub(crate) struct Own {
    style: StyleArc<ComputedValues>,
    /// Size, border and padding.
    box_: [f32; 10],
    scroll: (f64, f64),
    sum: u64,
    held: Vec<Held>,
}

impl PartialEq for Own {
    fn eq(&self, o: &Own) -> bool {
        StyleArc::ptr_eq(&self.style, &o.style) && self.box_ == o.box_ && self.scroll == o.scroll && self.sum == o.sum
    }
}

pub(crate) struct Known {
    own: Own,
    /// The number of the frame that has its commands.
    frame: u32,
    /// Its place then.
    at: Affine,
    /// The commands before those of its children, and after them.
    pub before: Range<usize>,
    pub after: Range<usize>,
    /// Its children are clipped to this, in its own pixels.
    pub clip: Option<Rect>,
    /// The command for that, counted from its first one.
    pub clip_at: Option<usize>,
}

/// What is remembered of the elements from one frame to the next.
#[derive(Default)]
pub struct Kept {
    known: HashMap<NodeId, Known, BuildHasherDefault<Sum>>,
    frame: u32,
    /// Scale, size of the window, theme: with another one everything is drawn anew.
    around: Option<(u64, u32, u32, u64)>,
    /// For checks: elements that were drawn anew in the last frame, and taken over.
    pub drawn: (u32, u32),
    /// What is being scrolled, and by how many device pixels beyond its edges the content is to be drawn, as far as there is any: to the left
    /// and above below zero, to the right and below above zero.
    pub further: Vec<(NodeId, Vec2)>,
}

impl Kept {
    /// The commands of the last frame are gone, or it was another one.
    pub fn forget(&mut self) {
        self.known.clear();
        self.around = None;
    }

    /// The same, and nothing is drawn for a while.
    pub fn rest(&mut self) {
        *self = Kept::default();
    }

    pub(crate) fn begin(&mut self, around: (u64, u32, u32, u64)) {
        if self.around.replace(around) != Some(around) {
            self.known.clear();
        }
        self.frame = self.frame.wrapping_add(1);
        self.drawn = (0, 0);
    }

    /// Those that were not drawn now have no commands in this frame.
    pub(crate) fn end(&mut self) {
        let now = self.frame;
        if self.known.len() > 2 * (self.drawn.0 + self.drawn.1) as usize {
            self.known.retain(|_, k| k.frame == now);
        }
    }

    /// The same as in the last frame: it, and how far it has moved.
    pub(crate) fn find(&mut self, node: NodeId, own: &Own, at: Affine) -> Option<(Known, Vec2)> {
        let last = self.frame.wrapping_sub(1);
        let (a, b) = {
            let k = self.known.get(&node).filter(|k| k.frame == last && k.own == *own)?;
            (k.at.as_coeffs(), at.as_coeffs())
        };
        if a[..4] != b[..4] {
            return None;
        }
        self.drawn.1 += 1;
        Some((self.known.remove(&node)?, Vec2::new(b[4] - a[4], b[5] - a[5])))
    }

    pub(crate) fn again(&mut self, node: NodeId, known: Known, at: Affine, before: Range<usize>, after: Range<usize>) {
        self.known.insert(node, Known { frame: self.frame, at, before, after, ..known });
    }

    pub(crate) fn put(&mut self, node: NodeId, own: Own, at: Affine, before: Range<usize>, after: Range<usize>, clip: (Option<Rect>, Option<usize>)) {
        self.drawn.0 += 1;
        self.known.insert(node, Known { own, frame: self.frame, at, before, after, clip: clip.0, clip_at: clip.1 });
    }
}

fn picture(sum: &mut Sum, held: &mut Vec<Held>, image: &ImageData) {
    match image {
        ImageData::Raster(r) => {
            sum.add(r.data.id());
            sum.add((r.width as u64) << 32 | r.height as u64);
        }
        ImageData::Svg(svg) => {
            sum.add(Arc::as_ptr(&svg.tree) as *const () as u64);
            held.push(Held::Svg(svg.tree.clone()));
        }
        ImageData::None => sum.add(1),
    }
}

impl Own {
    /// `None`: it is drawn anew each time, for it is drawn from something that is not looked at here.
    pub(crate) fn of(
        dom: &blitz_dom::BaseDocument,
        node: &Node,
        element: &ElementData,
        style: &StyleArc<ComputedValues>,
    ) -> Option<Own> {
        // Scroll bars come, go and are dragged.
        if element.list_item_data.is_some() || dom.scrollbar_opacity(node.id) > 0.0 {
            return None;
        }
        let (mut sum, mut held) = (Sum::default(), Vec::new());
        sum.add(node.flags.bits() as u64);
        for image in element.background_images.iter().chain(element.mask_images.iter()) {
            match image {
                Some(i) => {
                    sum.add(i.status.clone() as u64 + 2);
                    picture(&mut sum, &mut held, &i.image);
                }
                None => sum.add(0),
            }
        }
        match &element.special_data {
            SpecialElementData::None | SpecialElementData::Stylesheet(_) => {}
            SpecialElementData::CheckboxInput(on) => sum.add(*on as u64 + 7),
            SpecialElementData::Image(image) => picture(&mut sum, &mut held, image),
            #[cfg(feature = "custom-widget")]
            SpecialElementData::CustomWidget(w) => sum.add(w.widget.version()?),
            SpecialElementData::TextInput(t) => {
                let (e, focus) = (&t.editor, node.is_focussed());
                sum.text(e.displayed_text());
                sum.add(focus as u64 * 2 + e.is_composing() as u64);
                if focus || e.is_composing() {
                    sum.add(e.selection_anchor() as u64);
                    sum.add(e.selection_focus() as u64);
                }
                sum.numbers([t.scroll_offset, t.content_box_subpixel_offset.x, t.content_box_subpixel_offset.y, e.scale()]);
                sum.add(node.text_input_v_centering_offset().to_bits());
            }
            _ => return None,
        }
        // Sliders, check marks, number fields: by their attributes, and the pointer.
        if element.name.local == local_name!("input") {
            for a in element.attrs() {
                sum.text(&a.name.local);
                sum.text(&a.value);
            }
            sum.add(node.is_hovered() as u64 * 2 + node.is_active() as u64);
        }
        if node.flags.is_inline_root() {
            let text = element.inline_layout_data.as_ref()?;
            sum.add(text.stamp);
            sum.numbers([text.block_offset, text.content_box_subpixel_offset.x, text.content_box_subpixel_offset.y]);
            // What lies within the line has styles of its own, and so has what is around that.
            for s in text.layout.styles() {
                let mut at = Some(s.brush.id);
                while let Some(id) = at.filter(|id| *id != node.id) {
                    let inner = dom.get_node(id)?;
                    if let Some(style) = inner.primary_styles() {
                        let style: &StyleArc<ComputedValues> = &style;
                        sum.add(&**style as *const ComputedValues as u64);
                        held.push(Held::Style(style.clone()));
                    }
                    at = inner.parent;
                }
            }
        }
        let l = node.final_layout();
        // Children have places of their own. Only what the element draws by itself moves when it is scrolled.
        let moves = node.flags.is_inline_root() || !matches!(element.special_data, SpecialElementData::None);
        Some(Own {
            style: style.clone(),
            box_: [l.size.width, l.size.height, l.border.left, l.border.right, l.border.top, l.border.bottom, l.padding.left, l.padding.right, l.padding.top, l.padding.bottom],
            scroll: if moves { (node.scroll_offset().x, node.scroll_offset().y) } else { (0.0, 0.0) },
            sum: sum.0,
            held,
        })
    }
}
