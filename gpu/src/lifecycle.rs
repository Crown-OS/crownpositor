#[derive(Debug, Default, PartialEq, Eq)]
pub enum RendererState<Token> {
    #[default]
    Detached,
    Attached,
    /// Attached, and released when the timer `Token` fires.
    Releasing(Token),
}

/// What attaching a renderer has to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Attach<Token> {
    Create,
    AlreadyAttached,
    /// The renderer is still there; only the pending release goes.
    CancelRelease(Token),
}

impl<Token> RendererState<Token> {
    /// Marks the renderer attached. After [`Attach::Create`], the caller
    /// sets the state back with [`Self::failed_to_attach`] when it could
    /// not make one.
    pub fn attach(&mut self) -> Attach<Token> {
        match std::mem::replace(self, Self::Attached) {
            Self::Detached => Attach::Create,
            Self::Attached => Attach::AlreadyAttached,
            Self::Releasing(token) => Attach::CancelRelease(token),
        }
    }

    pub fn failed_to_attach(&mut self) {
        *self = Self::Detached;
    }

    /// Whether to start the release timer: a renderer is attached, no head
    /// of the GPU is lit, and the GPU is not the primary.
    pub fn should_release(&self, is_primary: bool, lit_heads: usize) -> bool {
        !is_primary && lit_heads == 0 && matches!(self, Self::Attached)
    }

    pub fn release_after(&mut self, token: Token) {
        *self = Self::Releasing(token);
    }

    /// The release timer fired. Returns whether to drop the renderer now.
    pub fn timer_fired(&mut self, lit_heads: usize) -> bool {
        match self {
            Self::Releasing(_) if lit_heads == 0 => {
                *self = Self::Detached;
                true
            }
            Self::Releasing(_) => {
                *self = Self::Attached;
                false
            }
            Self::Detached | Self::Attached => false,
        }
    }

    /// The GPU is going away. Returns the pending release to cancel, and
    /// whether a renderer is attached.
    pub fn detach_for_removal(&mut self) -> (Option<Token>, bool) {
        match std::mem::take(self) {
            Self::Detached => (None, false),
            Self::Attached => (None, true),
            Self::Releasing(token) => (Some(token), true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type FakeToken = u32;

    fn attached() -> RendererState<FakeToken> {
        let mut state = RendererState::default();
        assert_eq!(state.attach(), Attach::Create);
        state
    }

    #[test]
    fn the_first_head_creates_the_renderer_and_the_next_reuses_it() {
        let mut state = attached();
        assert_eq!(state, RendererState::Attached);
        assert_eq!(state.attach(), Attach::AlreadyAttached);
    }

    #[test]
    fn a_failed_attach_leaves_the_gpu_detached() {
        let mut state = attached();
        state.failed_to_attach();
        assert_eq!(state, RendererState::Detached);
        assert_eq!(state.attach(), Attach::Create);
    }

    #[test]
    fn the_last_head_going_off_starts_the_release_on_a_secondary_gpu_only() {
        let state = attached();
        assert!(state.should_release(false, 0));
        assert!(!state.should_release(false, 1));
        assert!(!state.should_release(true, 0));
        assert!(!RendererState::<FakeToken>::Detached.should_release(false, 0));
    }

    #[test]
    fn the_timer_releases_a_gpu_that_stayed_idle() {
        let mut state = attached();
        state.release_after(7);
        assert!(state.timer_fired(0));
        assert_eq!(state, RendererState::Detached);
        assert!(!state.timer_fired(0));
    }

    #[test]
    fn lighting_a_head_while_the_release_is_pending_cancels_it() {
        let mut state = attached();
        state.release_after(7);
        assert_eq!(state.attach(), Attach::CancelRelease(7));
        assert_eq!(state, RendererState::Attached);
        assert!(!state.timer_fired(0));
    }

    #[test]
    fn a_timer_that_finds_a_lit_head_keeps_the_renderer() {
        let mut state = attached();
        state.release_after(7);
        assert!(!state.timer_fired(1));
        assert_eq!(state, RendererState::Attached);
    }

    #[test]
    fn removing_the_gpu_cancels_a_pending_release() {
        let mut state = attached();
        state.release_after(7);
        assert_eq!(state.detach_for_removal(), (Some(7), true));
        assert_eq!(state.detach_for_removal(), (None, false));
        assert_eq!(attached().detach_for_removal(), (None, true));
    }
}
