//! The network behind `fetch`: macOS's URL loading. Nothing is kept here; the page keeps the
//! datasets as files of its own.

use std::sync::OnceLock;

use block2::DynBlock;
use futures_channel::mpsc::{unbounded, UnboundedSender};
use objc2::{define_class, msg_send, rc::Retained, runtime::ProtocolObject, AnyThread, DefinedClass};
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSObject, NSObjectProtocol, NSString, NSURL, NSURLResponse, NSURLSession,
    NSMutableURLRequest, NSURLSessionConfiguration, NSURLSessionDataDelegate, NSURLSessionDataTask, NSURLSessionDelegate, NSURLSessionResponseDisposition,
    NSURLSessionTask, NSURLSessionTaskDelegate,
};
use webish::net::{Part, Parts, Request};

/// Seconds without a byte after which a download has failed.
const PATIENCE: f64 = 30.0;

define_class!(
    // One for each request; called on a queue of macOS's.
    #[unsafe(super(NSObject))]
    #[ivars = UnboundedSender<Part>]
    struct Receiver;

    unsafe impl NSObjectProtocol for Receiver {}
    unsafe impl NSURLSessionDelegate for Receiver {}

    unsafe impl NSURLSessionTaskDelegate for Receiver {
        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn done(&self, _: &NSURLSession, _: &NSURLSessionTask, e: Option<&NSError>) {
            if let Some(e) = e {
                let _ = self.ivars().unbounded_send(Part::Failed(e.localizedDescription().to_string()));
            }
            self.ivars().close_channel();
        }
    }

    unsafe impl NSURLSessionDataDelegate for Receiver {
        #[unsafe(method(URLSession:dataTask:didReceiveResponse:completionHandler:))]
        fn answered(&self, _: &NSURLSession, _: &NSURLSessionDataTask, r: &NSURLResponse, go_on: &DynBlock<dyn Fn(NSURLSessionResponseDisposition)>) {
            let status = r.downcast_ref::<NSHTTPURLResponse>().map_or(0, |r| r.statusCode());
            let length = u64::try_from(r.expectedContentLength()).ok();
            let says = |k: &str| r.downcast_ref::<NSHTTPURLResponse>()?.valueForHTTPHeaderField(&NSString::from_str(k)).map(|v| v.to_string());
            // A weak tag does not promise the same bytes.
            let tag = says("ETag").filter(|t| !t.starts_with("W/")).or_else(|| says("Last-Modified"));
            let wait = says("Retry-After").and_then(|t| t.trim().parse().ok());
            let _ = self.ivars().unbounded_send(Part::Head { status: status as u16, length, tag, wait });
            go_on.call((NSURLSessionResponseDisposition::Allow,));
        }

        #[unsafe(method(URLSession:dataTask:didReceiveData:))]
        fn received(&self, _: &NSURLSession, task: &NSURLSessionDataTask, data: &NSData) {
            // Nobody listens any more: the rest is not needed.
            if self.ivars().unbounded_send(Part::Bytes(data.to_vec())).is_err() {
                task.cancel();
            }
        }
    }
);

impl Receiver {
    fn new(to: UnboundedSender<Part>) -> Retained<Receiver> {
        let this = Receiver::alloc().set_ivars(to);
        unsafe { msg_send![super(this), init] }
    }
}

/// One for all requests: they share their connections. It keeps nothing.
fn session() -> &'static NSURLSession {
    static SESSION: OnceLock<Retained<NSURLSession>> = OnceLock::new();
    SESSION.get_or_init(|| {
        let config = NSURLSessionConfiguration::ephemeralSessionConfiguration();
        config.setTimeoutIntervalForRequest(PATIENCE);
        config.setURLCache(None);
        NSURLSession::sessionWithConfiguration(&config)
    })
}

pub fn load(wanted: &Request) -> Parts {
    let (tx, rx) = unbounded();
    let Some(address) = NSURL::URLWithString(&NSString::from_str(&wanted.url)) else {
        let _ = tx.unbounded_send(Part::Failed(format!("Not an address: {}", wanted.url)));
        return rx;
    };
    let request = NSMutableURLRequest::requestWithURL(&address);
    let say = |k: &str, v: &str| request.setValue_forHTTPHeaderField(Some(&NSString::from_str(v)), &NSString::from_str(k));
    say("User-Agent", "audio-dataset-client");
    if let Some(kind) = &wanted.accept {
        say("Accept", kind);
    }
    if wanted.exact {
        say("Accept-Encoding", "identity");
    }
    if wanted.from > 0 {
        say("Range", &format!("bytes={}-", wanted.from));
        if let Some(tag) = &wanted.tag {
            say("If-Range", tag);
        }
    }
    let task = session().dataTaskWithRequest(&request);
    task.setDelegate(Some(ProtocolObject::from_ref(&*Receiver::new(tx))));
    task.resume();
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    /// All parts of an answer.
    fn collect(url: &str) -> (Option<(u16, Option<u64>)>, Vec<u8>, Option<String>) {
        let mut rx = load(&Request::plain(url));
        let (mut head, mut bytes, mut failed) = (None, Vec::new(), None);
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            match rx.try_recv() {
                Ok(Part::Head { status, length, .. }) => head = Some((status, length)),
                Ok(Part::Bytes(b)) => bytes.extend(b),
                Ok(Part::Failed(e)) => failed = Some(e),
                Err(e) if e.is_closed() => return (head, bytes, failed),
                Err(_) => std::thread::sleep(Duration::from_millis(2)),
            }
            assert!(Instant::now() < end, "no end");
        }
    }

    /// Answers one request on this Mac with `head` and `body`.
    fn serve(head: String, body: Vec<u8>) -> String {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a%20file", server.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut s, _) = server.accept().unwrap();
            let mut request = [0; 4096];
            let _ = s.read(&mut request);
            s.write_all(head.as_bytes()).unwrap();
            s.write_all(&body).unwrap();
        });
        url
    }

    #[test]
    fn a_file_comes_whole_with_its_size() {
        let body: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 >> 3) as u8).collect();
        let url = serve(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()), body.clone());
        let (head, got, failed) = collect(&url);
        assert_eq!((head, failed), (Some((200, Some(3_000_000))), None));
        assert!(got == body);
    }

    #[test]
    fn failures_are_told() {
        let (head, _, _) = collect(&serve("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(), Vec::new()));
        assert_eq!(head.unwrap().0, 404);
        // Cut off in the middle.
        let (_, _, failed) = collect(&serve("HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n".into(), vec![1; 10]));
        assert!(failed.is_some());
        // Nobody there.
        assert!(collect("http://127.0.0.1:1/").2.is_some());
        assert!(collect("").2.is_some());
    }

    /// What the bulk download counts on: the rest of a file, uncompressed, and how long to wait.
    #[test]
    fn the_rest_of_a_file_is_asked_for() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a", server.local_addr().unwrap());
        let asked = std::thread::spawn(move || {
            let (mut s, _) = server.accept().unwrap();
            let mut request = [0; 4096];
            let n = s.read(&mut request).unwrap();
            s.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 3\r\nETag: \"x\"\r\nRetry-After: 7\r\nConnection: close\r\n\r\nabc").unwrap();
            String::from_utf8_lossy(&request[..n]).to_lowercase()
        });
        let mut rx = load(&Request { from: 5, tag: Some("\"x\"".into()), exact: true, ..Request::plain(&url) });
        let end = Instant::now() + Duration::from_secs(10);
        let first = loop {
            if let Ok(p) = rx.try_recv() {
                break p;
            }
            assert!(Instant::now() < end, "no answer");
            std::thread::sleep(Duration::from_millis(2));
        };
        assert!(matches!(first, Part::Head { status: 206, length: Some(3), tag: Some(t), wait: Some(7) } if t == "\"x\""));
        let asked = asked.join().unwrap();
        for line in ["range: bytes=5-", "if-range: \"x\"", "accept-encoding: identity", "user-agent: audio-dataset-client"] {
            assert!(asked.contains(line), "{line} is not in {asked}");
        }
    }
}
