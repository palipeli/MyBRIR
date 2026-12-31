//! The network behind `fetch`: macOS's URL loading. Nothing is kept here; the page keeps the
//! datasets as files of its own.

use block2::DynBlock;
use futures_channel::mpsc::{unbounded, UnboundedSender};
use objc2::{define_class, msg_send, rc::Retained, runtime::ProtocolObject, AnyThread, DefinedClass};
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSObject, NSObjectProtocol, NSString, NSURL, NSURLRequest, NSURLResponse, NSURLSession,
    NSURLSessionConfiguration, NSURLSessionDataDelegate, NSURLSessionDataTask, NSURLSessionDelegate, NSURLSessionResponseDisposition,
    NSURLSessionTask, NSURLSessionTaskDelegate,
};
use webish::net::{Part, Parts};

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
            let _ = self.ivars().unbounded_send(Part::Head { status: status as u16, length });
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

pub fn download(url: &str) -> Parts {
    let (tx, rx) = unbounded();
    let Some(address) = NSURL::URLWithString(&NSString::from_str(url)) else {
        let _ = tx.unbounded_send(Part::Failed(format!("Not an address: {url}")));
        return rx;
    };
    let config = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    config.setTimeoutIntervalForRequest(PATIENCE);
    let receiver = Receiver::new(tx);
    let session = unsafe { NSURLSession::sessionWithConfiguration_delegate_delegateQueue(&config, Some(ProtocolObject::from_ref(&*receiver)), None) };
    session.dataTaskWithRequest(&NSURLRequest::requestWithURL(&address)).resume();
    // It lets go of the receiver when the task is done.
    session.finishTasksAndInvalidate();
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    /// All parts of an answer.
    fn collect(url: &str) -> (Option<(u16, Option<u64>)>, Vec<u8>, Option<String>) {
        let mut rx = download(url);
        let (mut head, mut bytes, mut failed) = (None, Vec::new(), None);
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            match rx.try_recv() {
                Ok(Part::Head { status, length }) => head = Some((status, length)),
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
}
