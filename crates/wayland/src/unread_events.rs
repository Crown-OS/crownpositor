//! How much a client may leave unread before it is disconnected.

use smithay::reexports::wayland_server::DisplayHandle;

/// An application that is busy does not read its events, and the default 4 KiB
/// fills in half a second under a 1000 Hz mouse. A client that is stuck for
/// good is still disconnected once it owes this much.
const UNREAD_EVENTS_LIMIT: usize = 1024 * 1024;

/// Raises the limit for every client that connects from now on.
pub fn raise_limit(display: &DisplayHandle) {
    display
        .backend_handle()
        .set_default_max_buffer_size(UNREAD_EVENTS_LIMIT);
}

#[cfg(test)]
mod tests {
    use std::{io::Read, os::unix::net::UnixStream, sync::Arc};

    use smithay::reexports::wayland_server::{
        Client, DataInit, Dispatch, Display, DisplayHandle,
        protocol::wl_pointer::{self, WlPointer},
    };

    use super::raise_limit;

    struct Compositor;

    impl Dispatch<WlPointer, ()> for Compositor {
        fn request(
            _: &mut Self,
            _: &Client,
            _: &WlPointer,
            _: wl_pointer::Request,
            _: &(),
            _: &DisplayHandle,
            _: &mut DataInit<'_, Self>,
        ) {
        }
    }

    /// The bytes of one `wl_pointer.motion` and `wl_pointer.frame`.
    const EVENT_BYTES: usize = 20 + 8;
    /// Ten seconds of a 1000 Hz mouse.
    const MOTIONS: usize = 10_000;

    #[test]
    fn a_busy_client_outlives_ten_seconds_of_mouse_motion() {
        let display = Display::<Compositor>::new().unwrap();
        let mut handle = display.handle();
        raise_limit(&handle);
        let (server, mut busy) = UnixStream::pair().unwrap();
        let client = handle.insert_client(server, Arc::new(())).unwrap();
        let pointer = client
            .create_resource::<WlPointer, (), Compositor>(&handle, 5, ())
            .unwrap();

        for time in 0..MOTIONS {
            pointer.motion(time as u32, 1.0, 1.0);
            pointer.frame();
            handle.flush_clients().unwrap();
        }

        busy.set_nonblocking(true).unwrap();
        let mut received = 0;
        let mut buffer = [0; 4096];
        while received < MOTIONS * EVENT_BYTES {
            let read = busy.read(&mut buffer).expect("events are missing");
            assert_ne!(read, 0, "the client was disconnected");
            received += read;
            handle.flush_clients().unwrap();
        }
        assert_eq!(received, MOTIONS * EVENT_BYTES, "no event was lost");
    }
}
