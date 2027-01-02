//! The network behind `fetch`: macOS's URL loading. Nothing is kept here; the page keeps the
//! datasets as files of its own.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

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
/// Maximum server-requested wait time we will honor (seconds).
const MAX_WAIT_SECS: u64 = 900;

fn now_unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Convert a UTC calendar date to Unix days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Parse RFC 7231 IMF-fixdate (e.g. `Wed, 21 Oct 2026 07:28:00 GMT`) into Unix epoch seconds.
fn parse_http_date(raw: &str) -> Option<u64> {
    let after_day = raw.trim().split_once(',').map_or(raw.trim(), |(_, rest)| rest.trim());
    let mut parts = after_day.split_whitespace();
    let day: u32 = parts.next()?.parse().ok()?;
    let month: u32 = match parts.next()? {
        "Jan" => 1, "Feb" => 2, "Mar" => 3, "Apr" => 4, "May" => 5, "Jun" => 6,
        "Jul" => 7, "Aug" => 8, "Sep" => 9, "Oct" => 10, "Nov" => 11, "Dec" => 12,
        _ => return None,
    };
    let year: i64 = parts.next()?.parse().ok()?;
    let time = parts.next()?;
    let tz = parts.next()?;
    if tz != "GMT" || parts.next().is_some() || !(1..=31).contains(&day) || year < 1970 {
        return None;
    }
    let mut hms = time.split(':');
    let h: u64 = hms.next()?.parse().ok()?;
    let m: u64 = hms.next()?.parse().ok()?;
    let s: u64 = hms.next()?.parse().ok()?;
    if hms.next().is_some() || h > 23 || m > 59 || s > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    if days < 0 {
        return None;
    }
    Some(days as u64 * 86_400 + h * 3_600 + m * 60 + s)
}

/// Parse `Retry-After` as either delta-seconds or HTTP-date, clamped to `1..=MAX_WAIT_SECS`.
fn parse_retry_after(raw: &str, now_secs: u64) -> Option<u64> {
    let t = raw.trim();
    if let Ok(secs) = t.parse::<u64>() {
        return Some(secs.clamp(1, MAX_WAIT_SECS));
    }
    let target = parse_http_date(t)?;
    Some(target.saturating_sub(now_secs).clamp(1, MAX_WAIT_SECS))
}

/// Determine rate-limit wait seconds from `Retry-After` or GitHub `X-RateLimit-*` headers.
fn parse_rate_limit_wait(retry_after: Option<&str>, remaining: Option<&str>, reset: Option<&str>, now_secs: u64) -> Option<u64> {
    if let Some(ra) = retry_after.and_then(|v| parse_retry_after(v, now_secs)) {
        return Some(ra);
    }
    if remaining.is_some_and(|v| v.trim() == "0") {
        if let Some(epoch) = reset.and_then(|v| v.trim().parse::<u64>().ok()) {
            return Some(epoch.saturating_sub(now_secs).clamp(1, MAX_WAIT_SECS));
        }
    }
    None
}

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
            let wait = parse_rate_limit_wait(
                says("Retry-After").as_deref(),
                says("X-RateLimit-Remaining").as_deref(),
                says("X-RateLimit-Reset").as_deref(),
                now_unix_secs(),
            );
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

    #[test]
    fn rate_limit_headers_are_parsed() {
        assert_eq!(parse_retry_after("7", 1000), Some(7));
        assert_eq!(parse_retry_after(" 0 ", 1000), Some(1));
        assert_eq!(parse_retry_after("9999", 1000), Some(MAX_WAIT_SECS));
        let target = parse_http_date("Wed, 21 Oct 2026 07:28:00 GMT").unwrap();
        assert_eq!(parse_retry_after("Wed, 21 Oct 2026 07:28:00 GMT", target - 42), Some(42));
        assert_eq!(parse_retry_after("Wed, 21 Oct 2026 07:28:00 GMT", target + 10), Some(1));
        assert_eq!(parse_retry_after("not a date", 1000), None);
        assert_eq!(parse_rate_limit_wait(None, Some("0"), Some("1035"), 1000), Some(35));
        assert_eq!(parse_rate_limit_wait(None, Some("5"), Some("1035"), 1000), None);
        assert_eq!(parse_rate_limit_wait(Some("12"), Some("0"), Some("1035"), 1000), Some(12));
    }
}
