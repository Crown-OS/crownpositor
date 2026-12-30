//! A client that reports when the compositor lets it draw and when its frames
//! are shown. One line for each event goes to standard output. All times are
//! microseconds on the monotonic clock.
//!
//! ```text
//! presentation_probe animate APP_ID          # a new frame on each callback
//! presentation_probe timed APP_ID DELAY_MS   # one frame, held until a set time
//! ```
//!
//! | Line | Meaning |
//! |---|---|
//! | `commit N AT` | frame N was sent |
//! | `callback N AT` | the frame callback of frame N arrived |
//! | `presented N SHOWN REFRESH_NS` | frame N was shown at SHOWN |
//! | `discarded N AT` | frame N was never shown |
//! | `target N AT` | frame N must not be shown before AT |

mod window;

use std::time::Duration;

use anyhow::{Context, bail};
use wayland_client::{Connection, globals::registry_queue_init};

use window::Window;

const USAGE: &str = "usage: presentation_probe animate APP_ID | timed APP_ID DELAY_MS";

fn main() -> anyhow::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let (app_id, delay) = match arguments[..] {
        ["animate", app_id] => (app_id, None),
        ["timed", app_id, delay] => {
            let delay = delay.parse().context("the delay must be in milliseconds")?;
            (app_id, Some(Duration::from_millis(delay)))
        }
        _ => bail!(USAGE),
    };

    let connection = Connection::connect_to_env().context("no Wayland compositor to talk to")?;
    let (globals, mut queue) = registry_queue_init::<Window>(&connection)?;
    let mut window = Window::open(&globals, &queue.handle(), app_id, delay.is_none())?;
    if let Some(delay) = delay {
        window.settle(&mut queue)?;
        window.draw_after(&globals, &queue.handle(), delay)?;
    }
    loop {
        queue.blocking_dispatch(&mut window)?;
    }
}
