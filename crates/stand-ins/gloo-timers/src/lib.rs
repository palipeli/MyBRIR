pub mod callback {
    pub use webish::timers::{Interval, Timeout};
}
pub mod future {
    pub use webish::timers::TimeoutFuture;
}
