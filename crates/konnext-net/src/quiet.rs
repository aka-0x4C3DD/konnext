use std::time::Duration;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QuietLinkState {
    local_idle: bool,
    remote_idle: bool,
}

impl QuietLinkState {
    pub const ACTIVE_PING: Duration = Duration::from_secs(1);
    pub const ACTIVE_TIMEOUT: Duration = Duration::from_secs(8);
    pub const QUIET_PING: Duration = Duration::from_secs(300);
    pub const QUIET_TIMEOUT: Duration = Duration::from_mins(11);

    pub fn set_local_idle(&mut self, idle: bool) {
        self.local_idle = idle;
    }

    pub fn set_remote_idle(&mut self, idle: bool) {
        self.remote_idle = idle;
    }

    #[must_use]
    pub const fn is_quiet(self) -> bool {
        self.local_idle && self.remote_idle
    }

    #[must_use]
    pub const fn ping_interval(self) -> Duration {
        if self.is_quiet() {
            Self::QUIET_PING
        } else {
            Self::ACTIVE_PING
        }
    }

    #[must_use]
    pub const fn timeout_duration(self) -> Duration {
        if self.is_quiet() {
            Self::QUIET_TIMEOUT
        } else {
            Self::ACTIVE_TIMEOUT
        }
    }
}
