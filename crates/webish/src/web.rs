//! What `web_sys` offers: typed names for the same values.

use crate::{bindgen::JsCast, classes, dom::{self, is_a}, js::Function, JsValue};

type R<T = ()> = Result<T, JsValue>;

classes! {
    EventTarget: JsValue, |v| is_a(v, "EventTarget");
    Node: EventTarget, |v| is_a(v, "Node");
    Element: Node, |v| is_a(v, "Element");
    HtmlElement: Element, |v| is_a(v, "HTMLElement");
    HtmlInputElement: HtmlElement, |v| is_a(v, "HTMLInputElement");
    HtmlSelectElement: HtmlElement, |v| is_a(v, "HTMLSelectElement");
    HtmlCanvasElement: HtmlElement, |v| is_a(v, "HTMLCanvasElement");
    Document: Node, |v| is_a(v, "Document");
    Window: EventTarget, |v| is_a(v, "Window");
    Event: JsValue, |v| is_a(v, "Event");
    NodeList: JsValue, JsValue::is_array;
    DomRect: JsValue, JsValue::is_object;
    DomTokenList: JsValue, |v| is_a(v, "DOMTokenList");
    CssStyleDeclaration: JsValue, |v| is_a(v, "CSSStyleDeclaration");
    MutationObserver: JsValue, JsValue::is_object;
    MutationObserverInit: JsValue, JsValue::is_object;
    EventInit: JsValue, JsValue::is_object;
    MediaQueryList: EventTarget, JsValue::is_object;
    Storage: JsValue, JsValue::is_object;
    Url: JsValue, JsValue::is_object;
    UrlSearchParams: JsValue, JsValue::is_object;
    Location: JsValue, JsValue::is_object;
    MessageChannel: JsValue, JsValue::is_object;
    MessagePort: EventTarget, JsValue::is_object;
    Blob: JsValue, |v| is_a(v, "Blob");
    BlobPropertyBag: JsValue, JsValue::is_object;
    Performance: JsValue, |_| true;
    BaseAudioContext: JsValue, |_| true;
    AnalyserNode: JsValue, |v| is_a(v, "AnalyserNode");
}

impl Node {
    pub const TEXT_NODE: u16 = 3;
    pub fn node_type(&self) -> u16 {
        self.0.get("nodeType").number() as u16
    }
    fn node(&self, key: &str) -> Option<Node> {
        Some(self.0.get(key)).filter(JsValue::is_truthy).map(Node)
    }
    pub fn first_child(&self) -> Option<Node> {
        self.node("firstChild")
    }
    pub fn next_sibling(&self) -> Option<Node> {
        self.node("nextSibling")
    }
    pub fn parent_node(&self) -> Option<Node> {
        self.node("parentNode")
    }
    pub fn parent_element(&self) -> Option<Element> {
        self.node("parentElement").map(JsCast::unchecked_into)
    }
    pub fn child_nodes(&self) -> NodeList {
        NodeList(self.0.get("childNodes"))
    }
    pub fn text_content(&self) -> Option<String> {
        self.0.get("textContent").as_string()
    }
    pub fn set_text_content(&self, t: Option<&str>) {
        self.0.set("textContent", t.unwrap_or_default());
    }
    pub fn set_node_value(&self, t: Option<&str>) {
        self.set_text_content(t);
    }
    pub fn append_child(&self, n: &Node) -> R<Node> {
        self.0.call("appendChild", &[n.into()]).map(Node)
    }
    pub fn insert_before(&self, n: &Node, before: Option<&Node>) -> R<Node> {
        self.0.call("insertBefore", &[n.into(), before.map(JsValue::from).unwrap_or(JsValue::Null)]).map(Node)
    }
    pub fn remove_child(&self, n: &Node) -> R<Node> {
        self.0.call("removeChild", &[n.into()]).map(Node)
    }
    pub fn contains(&self, n: Option<&Node>) -> bool {
        n.is_some_and(|n| self.0.call("contains", &[n.into()]).is_ok_and(|v| v.is_truthy()))
    }
    pub fn base_uri(&self) -> R<Option<String>> {
        Ok(dom::document().get("baseURI").as_string())
    }
    pub fn is_connected(&self) -> bool {
        self.0.get("isConnected").is_truthy()
    }
}

fn query(v: &JsValue, s: &str) -> R<Option<Element>> {
    v.call("querySelector", &[s.into()]).map(|v| Some(v).filter(JsValue::is_truthy).map(Element))
}
fn query_all(v: &JsValue, s: &str) -> R<NodeList> {
    v.call("querySelectorAll", &[s.into()]).map(NodeList)
}

impl Element {
    fn n(&self) -> dom::Id {
        dom::node_of(&self.0).unwrap_or_default()
    }
    pub fn id(&self) -> String {
        self.0.get("id").text()
    }
    pub fn set_id(&self, v: &str) {
        self.0.set("id", v);
    }
    pub fn tag_name(&self) -> String {
        self.0.get("tagName").text()
    }
    pub fn class_name(&self) -> String {
        self.0.get("className").text()
    }
    pub fn set_class_name(&self, v: &str) {
        self.0.set("className", v);
    }
    pub fn class_list(&self) -> DomTokenList {
        DomTokenList(self.0.get("classList"))
    }
    pub fn get_attribute(&self, k: &str) -> Option<String> {
        dom::attr(self.n(), k)
    }
    pub fn has_attribute(&self, k: &str) -> bool {
        self.get_attribute(k).is_some()
    }
    pub fn set_attribute(&self, k: &str, v: &str) -> R {
        dom::set_attr(self.n(), k, v);
        Ok(())
    }
    pub fn remove_attribute(&self, k: &str) -> R {
        dom::clear_attr(self.n(), k);
        Ok(())
    }
    pub fn toggle_attribute_with_force(&self, k: &str, on: bool) -> R<bool> {
        if on { dom::set_attr(self.n(), k, "") } else { dom::clear_attr(self.n(), k) }
        Ok(on)
    }
    pub fn query_selector(&self, s: &str) -> R<Option<Element>> {
        query(&self.0, s)
    }
    pub fn query_selector_all(&self, s: &str) -> R<NodeList> {
        query_all(&self.0, s)
    }
    pub fn matches(&self, s: &str) -> R<bool> {
        self.0.call("matches", &[s.into()]).map(|v| v.is_truthy())
    }
    pub fn closest(&self, s: &str) -> R<Option<Element>> {
        self.0.call("closest", &[s.into()]).map(|v| Some(v).filter(JsValue::is_truthy).map(Element))
    }
    pub fn get_bounding_client_rect(&self) -> DomRect {
        DomRect(self.0.call("getBoundingClientRect", &[]).unwrap_or_default())
    }
    pub fn client_width(&self) -> i32 {
        self.0.get("clientWidth").number() as i32
    }
    pub fn client_height(&self) -> i32 {
        self.0.get("clientHeight").number() as i32
    }
    /// The width of the borders.
    pub fn client_left(&self) -> i32 {
        ((self.0.get("offsetWidth").number() - self.0.get("clientWidth").number()) / 2.0) as i32
    }
    pub fn client_top(&self) -> i32 {
        ((self.0.get("offsetHeight").number() - self.0.get("clientHeight").number()) / 2.0) as i32
    }
    pub fn scroll_top(&self) -> i32 {
        self.0.get("scrollTop").number() as i32
    }
    pub fn set_scroll_top(&self, v: i32) {
        self.0.set("scrollTop", v);
    }
    pub fn scroll_height(&self) -> i32 {
        self.0.get("scrollHeight").number() as i32
    }
    pub fn scroll_width(&self) -> i32 {
        self.0.get("scrollWidth").number() as i32
    }
    pub fn set_inner_html(&self, html: &str) {
        self.0.set("innerHTML", html);
    }
    pub fn remove(&self) {
        let _ = self.0.call("remove", &[]);
    }
    pub fn first_element_child(&self) -> Option<Element> {
        Some(self.0.get("firstElementChild")).filter(JsValue::is_truthy).map(Element)
    }
    pub fn previous_element_sibling(&self) -> Option<Element> {
        Some(self.0.get("previousElementSibling")).filter(JsValue::is_truthy).map(Element)
    }
    pub fn next_element_sibling(&self) -> Option<Element> {
        Some(self.0.get("nextElementSibling")).filter(JsValue::is_truthy).map(Element)
    }
}

impl HtmlElement {
    pub fn style(&self) -> CssStyleDeclaration {
        CssStyleDeclaration(self.0.get("style"))
    }
    pub fn hidden(&self) -> bool {
        self.0.get("hidden").is_truthy()
    }
    pub fn set_hidden(&self, on: bool) {
        self.0.set("hidden", on);
    }
    pub fn title(&self) -> String {
        self.0.get("title").text()
    }
    pub fn set_title(&self, v: &str) {
        self.0.set("title", v);
    }
    pub fn offset_width(&self) -> i32 {
        self.0.get("offsetWidth").number() as i32
    }
    pub fn offset_height(&self) -> i32 {
        self.0.get("offsetHeight").number() as i32
    }
    pub fn offset_top(&self) -> i32 {
        self.0.get("offsetTop").number() as i32
    }
    pub fn offset_left(&self) -> i32 {
        self.0.get("offsetLeft").number() as i32
    }
    pub fn offset_parent(&self) -> Option<Element> {
        Some(self.0.get("offsetParent")).filter(JsValue::is_truthy).map(Element)
    }
    pub fn focus(&self) -> R {
        self.0.call("focus", &[]).map(drop)
    }
    pub fn click(&self) {
        let _ = self.0.call("click", &[]);
    }
}

impl HtmlInputElement {
    pub fn value(&self) -> String {
        self.0.get("value").text()
    }
    pub fn set_value(&self, v: &str) {
        self.0.set("value", v);
    }
    pub fn checked(&self) -> bool {
        self.0.get("checked").is_truthy()
    }
    pub fn set_checked(&self, on: bool) {
        self.0.set("checked", on);
    }
    pub fn set_disabled(&self, on: bool) {
        self.0.set("disabled", on);
    }
    pub fn set_type(&self, v: &str) {
        self.0.set("type", v);
    }
}
impl HtmlSelectElement {
    pub fn value(&self) -> String {
        self.0.get("value").text()
    }
    pub fn set_value(&self, v: &str) {
        self.0.set("value", v);
    }
    pub fn selected_index(&self) -> i32 {
        self.0.get("selectedIndex").number() as i32
    }
}

impl Document {
    pub fn get_element_by_id(&self, id: &str) -> Option<Element> {
        dom::with(|d| d.get_element_by_id(id)).flatten().map(|n| Element(dom::element(n)))
    }
    pub fn query_selector(&self, s: &str) -> R<Option<Element>> {
        query(&self.0, s)
    }
    pub fn query_selector_all(&self, s: &str) -> R<NodeList> {
        query_all(&self.0, s)
    }
    pub fn create_element(&self, tag: &str) -> R<Element> {
        self.0.call("createElement", &[tag.into()]).map(Element)
    }
    pub fn create_element_ns(&self, _: Option<&str>, tag: &str) -> R<Element> {
        self.create_element(tag)
    }
    pub fn create_text_node(&self, t: &str) -> Node {
        Node(self.0.call("createTextNode", &[t.into()]).unwrap_or_default())
    }
    pub fn document_element(&self) -> Option<Element> {
        Some(Element(self.0.get("documentElement")))
    }
    pub fn body(&self) -> Option<HtmlElement> {
        Some(self.0.get("body")).filter(JsValue::is_truthy).map(HtmlElement)
    }
    pub fn active_element(&self) -> Option<Element> {
        Some(self.0.get("activeElement")).filter(JsValue::is_truthy).map(Element)
    }
    pub fn hidden(&self) -> bool {
        self.0.get("hidden").is_truthy()
    }
    pub fn has_focus(&self) -> R<bool> {
        Ok(!self.0.get("unfocused").is_truthy())
    }
}

pub fn window() -> Option<Window> {
    Some(Window(dom::window()))
}
impl Window {
    pub fn document(&self) -> Option<Document> {
        Some(Document(dom::document()))
    }
    pub fn inner_width(&self) -> R<JsValue> {
        Ok(self.0.get("innerWidth"))
    }
    pub fn inner_height(&self) -> R<JsValue> {
        Ok(self.0.get("innerHeight"))
    }
    pub fn device_pixel_ratio(&self) -> f64 {
        self.0.get("devicePixelRatio").number()
    }
    pub fn request_animation_frame(&self, f: &Function) -> R<i32> {
        self.0.call("requestAnimationFrame", &[f.into()]).map(|v| v.number() as i32)
    }
    pub fn cancel_animation_frame(&self, id: i32) -> R {
        dom::cancel_frame(id);
        Ok(())
    }
    pub fn set_timeout_with_callback_and_timeout_and_arguments_0(&self, f: &Function, ms: i32) -> R<i32> {
        let f = f.clone();
        Ok(crate::promise::later(std::time::Duration::from_millis(ms.max(0) as u64), move || {
            let _ = f.call0(&JsValue::Undefined);
        }))
    }
    pub fn clear_timeout_with_handle(&self, id: i32) {
        crate::promise::cancel(id);
    }
    pub fn get_computed_style(&self, e: &Element) -> R<Option<CssStyleDeclaration>> {
        Ok(Some(CssStyleDeclaration(dom::computed(&e.0))))
    }
}

impl Location {
    fn part(&self, k: &str) -> R<String> {
        Ok(self.0.get(k).text())
    }
    pub fn hash(&self) -> R<String> {
        self.part("hash")
    }
    pub fn href(&self) -> R<String> {
        self.part("href")
    }
    pub fn origin(&self) -> R<String> {
        self.part("origin")
    }
    pub fn pathname(&self) -> R<String> {
        self.part("pathname")
    }
    pub fn search(&self) -> R<String> {
        self.part("search")
    }
}
impl Window {
    pub fn location(&self) -> Location {
        Location(self.0.get("location"))
    }
    pub fn local_storage(&self) -> R<Option<Storage>> {
        Ok(Some(self.0.get("localStorage")).filter(JsValue::is_truthy).map(Storage))
    }
    pub fn match_media(&self, query: &str) -> R<Option<MediaQueryList>> {
        self.0.call("matchMedia", &[query.into()]).map(|v| Some(MediaQueryList(v)))
    }
    pub fn scroll_x(&self) -> R<f64> {
        Ok(0.0)
    }
    pub fn scroll_y(&self) -> R<f64> {
        Ok(0.0)
    }
    /// The page itself does not scroll.
    pub fn scroll_to_with_x_and_y(&self, _: f64, _: f64) {}
    pub fn clear_interval_with_handle(&self, id: i32) {
        crate::promise::cancel(id);
    }
    /// Unlike in a browser, the answers come later: see `dom::ask`.
    pub async fn prompt_with_message_and_default(&self, text: &str, default: &str) -> R<Option<String>> {
        crate::promise::JsFuture::from(self.0.call("prompt", &[text.into(), default.into()])?).await.map(|v| v.as_string())
    }
    pub async fn confirm_with_message(&self, text: &str) -> R<bool> {
        crate::promise::JsFuture::from(self.0.call("confirm", &[text.into()])?).await.map(|v| v.is_truthy())
    }
}

fn plain() -> JsValue {
    JsValue::new(crate::value::Kind::Plain)
}

impl MediaQueryList {
    pub fn matches(&self) -> bool {
        self.0.get("matches").is_truthy()
    }
}
impl Storage {
    pub fn get_item(&self, k: &str) -> R<Option<String>> {
        self.0.call("getItem", &[k.into()]).map(|v| v.as_string())
    }
    pub fn set_item(&self, k: &str, v: &str) -> R {
        self.0.call("setItem", &[k.into(), v.into()]).map(drop)
    }
    pub fn remove_item(&self, k: &str) -> R {
        self.0.call("removeItem", &[k.into()]).map(drop)
    }
}

impl MutationObserver {
    pub fn new(f: &Function) -> R<MutationObserver> {
        let o = plain();
        o.set("f", f);
        Ok(MutationObserver(o))
    }
    pub fn observe_with_options(&self, to: &Node, how: &MutationObserverInit) -> R {
        dom::watch(&self.0, &self.0.get("f"), to.as_ref(), &how.0);
        Ok(())
    }
    pub fn disconnect(&self) {
        dom::unwatch(&self.0);
    }
}
macro_rules! switches {
    ($t:ident: $($f:ident $k:literal),*) => {
        impl Default for $t {
            fn default() -> $t {
                $t::new()
            }
        }
        impl $t {
            pub fn new() -> $t {
                $t(plain())
            }
            $(pub fn $f(&self, on: bool) {
                self.0.set($k, on);
            })*
        }
    };
}
switches!(MutationObserverInit: set_attributes "attributes", set_child_list "childList", set_subtree "subtree", set_character_data "characterData");
switches!(EventInit: set_bubbles "bubbles", set_cancelable "cancelable");
switches!(BlobPropertyBag:);
impl MutationObserverInit {
    pub fn set_attribute_filter(&self, names: &JsValue) {
        self.0.set("attributeFilter", names);
    }
}
impl BlobPropertyBag {
    pub fn set_type(&self, t: &str) {
        self.0.set("type", t);
    }
}
impl Blob {
    pub fn new_with_u8_array_sequence_and_options(parts: &JsValue, how: &BlobPropertyBag) -> R<Blob> {
        Ok(Blob(crate::files::blob(parts, &how.0)))
    }
}
impl Url {
    pub fn new_with_base(path: &str, base: &str) -> R<Url> {
        let o = plain();
        let root = base.split('/').take(3).collect::<Vec<_>>().join("/");
        o.set("href", if path.contains("://") { path.to_string() } else { format!("{root}/{}", path.trim_start_matches(['.', '/'])) });
        Ok(Url(o))
    }
    pub fn href(&self) -> String {
        self.0.get("href").text()
    }
    pub fn create_object_url_with_blob(b: &Blob) -> R<String> {
        dom::window().get("URL").call("createObjectURL", &[b.into()]).map(|v| v.text())
    }
    pub fn revoke_object_url(url: &str) -> R {
        dom::window().get("URL").call("revokeObjectURL", &[url.into()]).map(drop)
    }
}
impl UrlSearchParams {
    pub fn new_with_str(_: &str) -> R<UrlSearchParams> {
        Ok(UrlSearchParams(plain()))
    }
    pub fn get(&self, _: &str) -> Option<String> {
        None
    }
}
impl MessageChannel {
    /// Two ports; what is posted to one arrives at the other.
    pub fn new() -> R<MessageChannel> {
        let c = plain();
        let (a, b) = crate::globals::ports();
        c.set("port1", a);
        c.set("port2", b);
        Ok(MessageChannel(c))
    }
    pub fn port1(&self) -> MessagePort {
        MessagePort(self.0.get("port1"))
    }
    pub fn port2(&self) -> MessagePort {
        MessagePort(self.0.get("port2"))
    }
}
impl MessagePort {
    pub fn post_message(&self, v: &JsValue) -> R {
        self.0.call("postMessage", &[v.clone()]).map(drop)
    }
    pub fn start(&self) {}
    pub fn close(&self) {
        let _ = self.0.call("close", &[]);
    }
    pub fn set_onmessage(&self, f: Option<&Function>) {
        self.0.set("onmessage", f.map(JsValue::from));
    }
}
impl Performance {
    pub fn now(&self) -> f64 {
        crate::time::since_start()
    }
}
impl BaseAudioContext {
    pub fn sample_rate(&self) -> f32 {
        self.0.get("sampleRate").number() as f32
    }
}
type Reader = Box<dyn FnMut(&mut [f32], f32)>;
thread_local!(static READERS: std::cell::RefCell<Vec<Reader>> = const { std::cell::RefCell::new(Vec::new()) });

/// For an analyser's `getFloat...Data`: `read` fills the numbers, given what share of the last ones is to stay.
pub fn reader(read: impl FnMut(&mut [f32], f32) + 'static) -> JsValue {
    READERS.with_borrow_mut(|r| {
        r.push(Box::new(read));
        JsValue::from(r.len() as f64 - 1.0)
    })
}

/// What the audio side fills in: see `Host` of the app's analyser.
impl AnalyserNode {
    fn numbers(&self, what: &str, to: &mut [f32]) {
        // Filled in place: through values it took a third of the meters' time.
        if let Some(i) = self.0.get(what).as_f64() {
            let keep = self.0.get("smoothingTimeConstant").number() as f32;
            return READERS.with_borrow_mut(|r| r[i as usize](to, keep));
        }
        let a = crate::js::Float32Array::new_with_length(to.len() as u32);
        if self.0.call(what, &[a.as_ref().clone()]).is_ok() {
            a.copy_to(to);
        }
    }
    pub fn get_float_time_domain_data(&self, to: &mut [f32]) {
        self.numbers("getFloatTimeDomainData", to);
    }
    pub fn get_float_frequency_data(&self, to: &mut [f32]) {
        self.numbers("getFloatFrequencyData", to);
    }
    /// Not in a browser: the same levels as power, which nobody has to take out of the decibels again.
    pub fn get_float_power_data(&self, to: &mut [f32]) {
        self.numbers("getFloatPowerData", to);
    }
    pub fn context(&self) -> BaseAudioContext {
        BaseAudioContext(self.0.get("context"))
    }
    pub fn fft_size(&self) -> u32 {
        self.0.get("fftSize").number() as u32
    }
    pub fn set_fft_size(&self, n: u32) {
        self.0.set("fftSize", n);
    }
    pub fn frequency_bin_count(&self) -> u32 {
        self.fft_size() / 2
    }
    pub fn set_smoothing_time_constant(&self, v: f64) {
        self.0.set("smoothingTimeConstant", v);
    }
}

impl Event {
    pub fn new(kind: &str) -> R<Event> {
        Ok(Event(dom::event(kind, false)))
    }
    pub fn new_with_event_init_dict(kind: &str, how: &EventInit) -> R<Event> {
        Ok(Event(dom::event(kind, how.0.get("bubbles").is_truthy())))
    }
    pub fn target(&self) -> Option<EventTarget> {
        Some(self.0.get("target")).filter(JsValue::is_truthy).map(EventTarget)
    }
    pub fn prevent_default(&self) {
        let _ = self.0.call("preventDefault", &[]);
    }
    pub fn stop_propagation(&self) {
        let _ = self.0.call("stopPropagation", &[]);
    }
    pub fn type_(&self) -> String {
        self.0.get("type").text()
    }
}
impl EventTarget {
    pub fn dispatch_event(&self, e: &Event) -> R<bool> {
        Ok(!dom::send(&self.0, &e.0))
    }
}

impl NodeList {
    pub fn length(&self) -> u32 {
        crate::object::length(&self.0) as u32
    }
    pub fn item(&self, i: u32) -> Option<Node> {
        Some(crate::object::index(&self.0, i as usize)).filter(JsValue::is_truthy).map(Node)
    }
    pub fn get(&self, i: u32) -> Option<Node> {
        self.item(i)
    }
}

macro_rules! sides {
    ($($n:ident),*) => { impl DomRect { $(pub fn $n(&self) -> f64 { self.0.get(stringify!($n)).number() })* } };
}
sides!(x, y, left, top, right, bottom, width, height);

impl DomTokenList {
    pub fn contains(&self, c: &str) -> bool {
        self.0.call("contains", &[c.into()]).is_ok_and(|v| v.is_truthy())
    }
    pub fn add_1(&self, c: &str) -> R {
        self.0.call("add", &[c.into()]).map(drop)
    }
    pub fn remove_1(&self, c: &str) -> R {
        self.0.call("remove", &[c.into()]).map(drop)
    }
    pub fn toggle(&self, c: &str) -> R<bool> {
        self.0.call("toggle", &[c.into()]).map(|v| v.is_truthy())
    }
    pub fn toggle_with_force(&self, c: &str, on: bool) -> R<bool> {
        self.0.call("toggle", &[c.into(), on.into()]).map(|v| v.is_truthy())
    }
}
impl CssStyleDeclaration {
    pub fn set_property(&self, k: &str, v: &str) -> R {
        self.0.call("setProperty", &[k.into(), v.into()]).map(drop)
    }
    pub fn remove_property(&self, k: &str) -> R<String> {
        self.0.call("removeProperty", &[k.into()]).map(|_| String::new())
    }
    pub fn get_property_value(&self, k: &str) -> R<String> {
        self.0.call("getPropertyValue", &[k.into()]).map(|v| v.text())
    }
}

macro_rules! up {
    ($($a:ident => $($b:ident)*;)*) => { $($(impl From<$a> for $b {
        fn from(v: $a) -> $b {
            v.unchecked_into()
        }
    })*)* };
}
up! {
    Element => Node EventTarget;
    HtmlElement => Element Node EventTarget;
    HtmlInputElement => HtmlElement Element Node EventTarget;
    HtmlCanvasElement => HtmlElement Element Node EventTarget;
    Node => EventTarget;
    Document => Node EventTarget;
    Window => EventTarget;
}
