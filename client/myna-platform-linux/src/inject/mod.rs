//! The text-injection boundary (plan T22, UD129 Text Injection Layer).
//!
//! The contract is `myna_platform::text_input`; this module holds its backends.
//! [`fcitx5::Fcitx5Injector`] and [`ibus::IbusInjector`] are the shipped
//! implementors, chosen per press by [`framework::FrameworkInjector`];
//! `mock::MockInjector` is the hermetic test fixture.

pub use myna_platform::text_input::{
    Activation, FocusEvent, InjectError, Injector, Support, Target, TextInputCapabilities,
};

pub mod fcitx5;
mod field;
pub mod framework;
pub mod ibus;
pub mod lazy;
mod lease;
#[cfg(any(test, feature = "test-support"))]
pub mod mock;
mod target;

/// The injector for a process that is not the daemon, such as `myna dictate`:
/// `IBus`, reached when the first target is asked for. fcitx5's addon speaks
/// to the daemon's socket alone, so a second process cannot use it.
pub fn for_process() -> lazy::LazyInjector {
    lazy::LazyInjector::new(lazy::IbusConnect)
}
