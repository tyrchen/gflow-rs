//! The system Google Chrome, driven through a minimal Chrome DevTools Protocol client.
//!
//! gf needs only a handful of DevTools methods (create and attach a page target, navigate,
//! evaluate a script, read cookies, close), so it speaks them directly over one WebSocket instead
//! of pulling in a full automation framework. That also keeps full control of Chrome's flags:
//! gf never passes `--enable-automation` and always passes
//! `--disable-blink-features=AutomationControlled`.

mod browser;
pub mod capture;
mod cdp;
mod launch;

pub use browser::{BrowserHandle, BrowserOptions, Minted};
pub use cdp::{Cdp, CdpEvent};
pub use launch::{ChromeProcess, Visibility, find_chrome, launch_for_login, launch_with_devtools};
