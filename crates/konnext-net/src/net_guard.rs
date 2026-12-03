use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::time::{Duration, Instant};

#[must_use]
pub fn is_private_or_tailscale_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || is_cgnat
        }
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            let is_ula = (seg0 & 0xfe00) == 0xfc00;
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            v6.is_loopback() || is_ula || is_link_local
        }
    }
}

#[derive(Debug)]
pub struct PairingRateLimiter {
    max_attempts: usize,
    window: Duration,
    lockout: Duration,
    attempts: HashMap<IpAddr, VecDeque<Instant>>,
    locked_until: HashMap<IpAddr, Instant>,
}

impl PairingRateLimiter {
    #[must_use]
    pub fn new(max_attempts: usize, window: Duration, lockout: Duration) -> Self {
        Self {
            max_attempts,
            window,
            lockout,
            attempts: HashMap::new(),
            locked_until: HashMap::new(),
        }
    }

    pub fn check_and_record(&mut self, ip: IpAddr, now: Instant) -> bool {
        if let Some(&until) = self.locked_until.get(&ip) {
            if now < until {
                return false;
            }
            self.locked_until.remove(&ip);
        }

        let queue = self.attempts.entry(ip).or_default();
        while let Some(&front) = queue.front() {
            if now.duration_since(front) > self.window {
                queue.pop_front();
            } else {
                break;
            }
        }

        if queue.len() >= self.max_attempts {
            self.locked_until.insert(ip, now + self.lockout);
            queue.clear();
            return false;
        }

        queue.push_back(now);
        true
    }
}
