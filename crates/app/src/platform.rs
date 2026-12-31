//! Where the app runs, for what differs between the desktop and the
//! browser. A value rather than a build flag, so a test on the desktop can
//! ask for either.

/// Where the app runs, for what the start screen says of each, the keys it
/// takes and the tile servers it can ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Desktop,
    Browser,
}

impl Platform {
    /// The one this build is for.
    pub const HERE: Self = if cfg!(target_arch = "wasm32") {
        Self::Browser
    } else {
        Self::Desktop
    };
}
