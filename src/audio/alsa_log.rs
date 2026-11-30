use std::io::{self, IsTerminal};

unsafe extern "C" {
    fn termune_alsa_quiet(enabled: std::ffi::c_int);
}

pub(crate) struct AlsaLogGuard(bool);

impl AlsaLogGuard {
    pub(crate) fn for_terminal() -> Self {
        let quiet = io::stderr().is_terminal();
        if quiet {
            // Install before starting workers that can call ALSA.
            unsafe { termune_alsa_quiet(1) };
        }
        Self(quiet)
    }
}

impl Drop for AlsaLogGuard {
    fn drop(&mut self) {
        if self.0 {
            // Playback has stopped and the alternate screen has been left.
            unsafe { termune_alsa_quiet(0) };
        }
    }
}
