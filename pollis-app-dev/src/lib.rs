//! Developer tooling for Pollis Apps (#2006), behind the `pollis app` CLI:
//!
//! - [`runner`]: run an App's handlers offline against fixtures through the
//!   real App host (`pollis-app-host`), for `pollis app test`;
//! - [`wizer`]: the deterministic pre-initializer ComponentizeJS runs, so the
//!   same source and lockfile build the same component;
//! - [`rustc_wrapper`]: cargo's `RUSTC_WRAPPER` for a Rust App's build, so
//!   the same source and lockfile build the same component on any host;
//! - `hash`: the App hash `pollis app build` prints, from
//!   `pollis_app_manifest::app_hash` (the one function the runtime and the
//!   apps use too).
//!
//! A library so the runtime can expose the same commands later
//! (`pollis-bot app …`) without a second binary.

pub mod runner;
pub mod rustc_wrapper;
pub mod wizer;

pub use runner::*;
