use protocols::crownos_android_shell::AndroidPeer;
use smithay::{
    reexports::wayland_server::DisplayHandle,
    wayland::security_context::{
        SecurityContext, SecurityContextHandler, SecurityContextListenerSource,
    },
};

use crate::{
    state::{ClientState, State},
    utils::client_identity,
};

/// Every client accepted on a sandbox engine's listener is tagged with the
/// context it came through, which is what `utils::privilege` checks, and with
/// the part of the Android runtime it is, if the context is Waydroid's. The
/// creator is identified once, as it creates the context, so a client that
/// connects after the creator disconnected gets the same answer.
impl SecurityContextHandler for State {
    fn context_created(&mut self, source: SecurityContextListenerSource, context: SecurityContext) {
        let creator = creator_peer(&self.common.display_handle, &context);
        let peer =
            client_identity::sandboxed_android_peer(context.sandbox_engine.as_deref(), creator);
        let inserted =
            self.common
                .event_loop_handle
                .insert_source(source, move |stream, _, state| {
                    ClientState::sandboxed(context.clone(), peer)
                        .insert(&mut state.common.display_handle, stream);
                });
        if let Err(err) = inserted {
            tracing::warn!(%err, "failed to listen on a security context");
        }
    }
}

/// What the client that created `context` is, if it is unsandboxed. Called
/// while the creator's request is handled, so the creator is connected.
fn creator_peer(display: &DisplayHandle, context: &SecurityContext) -> Option<AndroidPeer> {
    let data = display
        .backend_handle()
        .get_client_data(context.creator_client_id.clone())
        .ok()?;
    data.downcast_ref::<ClientState>()
        .filter(|creator| creator.security_context.is_none())
        .and_then(|creator| creator.android_peer)
}
