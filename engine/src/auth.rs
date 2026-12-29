use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use rand::RngCore;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Hash a password with Argon2id (argon2 crate defaults: m=19MiB, t=2, p=1,
/// which is the OWASP-recommended profile and still fine on old phones —
/// it runs once per login, not per request).
pub fn hash_password(password: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| e.to_string())
}

pub fn verify_password(password: &str, phc_hash: &str) -> bool {
    match PasswordHash::new(phc_hash) {
        Ok(parsed) => Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok(),
        Err(_) => false,
    }
}

/// Dummy Argon2id PHC (same parameters as a real hash; the password
/// behind it is not a credential). Login verifies against this when
/// no admin password is configured / the stored hash is malformed,
/// so response timing does not reveal that state (Phase 6 audit:
/// previously that path returned instantly).
pub const DUMMY_PASSWORD_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$bm9kZXZhZHVtbXlzYWx0$y3sxVJ35DG5qluBo2urqdgmYK1tdFZBV7ukXh6YYDEQ";

/// Constant-time byte comparison for usernames/tokens where applicable.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

pub fn new_session_token() -> String {
    let mut buf = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone)]
pub struct Session {
    pub username: String,
    /// Per-session CSRF token. Mutating requests authenticated by cookie
    /// must echo it in `X-CSRF-Token`; Bearer-authenticated requests are
    /// exempt (no ambient credential for a cross-site form to abuse).
    pub csrf_token: String,
    pub expires_at: Instant,
}

/// Hard cap on live sessions (Phase 5 audit: the store was
/// unbounded — repeated logins grew it until TTL expiry was noticed
/// by `active_count`). Expired sessions are pruned on create; at the
/// cap the earliest-expiring session is evicted.
pub const MAX_SESSIONS: usize = 256;

#[derive(Default)]
pub struct SessionStore {
    /// Keyed by SHA-256 hex of the session token, never the token
    /// itself (Phase 6 audit): a memory/log/debug dump of the store
    /// must not yield usable session credentials.
    sessions: HashMap<String, Session>,
}

fn session_key(token: &str) -> String {
    crate::cloud::hash::sha256_hex(token.as_bytes())
}

impl SessionStore {
    /// Returns `(session_token, csrf_token)`.
    pub fn create(&mut self, username: &str, ttl: Duration) -> (String, String) {
        let now = Instant::now();
        self.sessions.retain(|_, s| s.expires_at > now);
        while self.sessions.len() >= MAX_SESSIONS {
            let victim = self
                .sessions
                .iter()
                .min_by_key(|(_, s)| s.expires_at)
                .map(|(k, _)| k.clone());
            match victim {
                Some(k) => {
                    self.sessions.remove(&k);
                }
                None => break,
            }
        }
        let token = new_session_token();
        let csrf_token = new_session_token();
        self.sessions.insert(
            session_key(&token),
            Session {
                username: username.to_string(),
                csrf_token: csrf_token.clone(),
                expires_at: Instant::now() + ttl,
            },
        );
        (token, csrf_token)
    }

    pub fn validate(&mut self, token: &str) -> Option<Session> {
        let now = Instant::now();
        let key = session_key(token);
        match self.sessions.get(&key) {
            Some(s) if s.expires_at > now => Some(s.clone()),
            Some(_) => {
                self.sessions.remove(&key);
                None
            }
            None => None,
        }
    }

    pub fn revoke(&mut self, token: &str) {
        self.sessions.remove(&session_key(token));
    }

    pub fn active_count(&mut self) -> usize {
        let now = Instant::now();
        self.sessions.retain(|_, s| s.expires_at > now);
        self.sessions.len()
    }
}

/// CSRF check for cookie-authenticated mutations: header must be present
/// and match the session token in constant time.
pub fn csrf_ok(session: &Session, header_value: Option<&str>) -> bool {
    match header_value {
        Some(v) => constant_time_eq(v.trim().as_bytes(), session.csrf_token.as_bytes()),
        None => false,
    }
}

/// Per-IP login rate limiting: 5 failures inside 5 minutes locks the IP
/// out for 5 minutes. Prevents online password guessing on the LAN.
/// Hard cap on tracked IPs (Phase 5 audit: failures map was
/// unbounded across distinct source IPs; entries were only pruned
/// per-IP on access).
pub const MAX_TRACKED_IPS: usize = 1024;

#[derive(Default)]
pub struct LoginRateLimiter {
    failures: HashMap<String, Vec<Instant>>,
}

pub const MAX_FAILURES: usize = 5;
pub const WINDOW: Duration = Duration::from_secs(300);

impl LoginRateLimiter {
    pub fn is_locked(&mut self, ip: &str) -> bool {
        self.prune(ip);
        self.failures.get(ip).map(|v| v.len() >= MAX_FAILURES).unwrap_or(false)
    }

    pub fn record_failure(&mut self, ip: &str) {
        self.prune(ip);
        if !self.failures.contains_key(ip) && self.failures.len() >= MAX_TRACKED_IPS {
            // Drop expired/empty entries first; if still full, evict
            // an arbitrary other IP rather than growing without bound.
            let cutoff = Instant::now() - WINDOW;
            self.failures.retain(|_, v| {
                v.retain(|t| *t > cutoff);
                !v.is_empty()
            });
            if self.failures.len() >= MAX_TRACKED_IPS {
                if let Some(victim) = self.failures.keys().next().cloned() {
                    self.failures.remove(&victim);
                }
            }
        }
        self.failures.entry(ip.to_string()).or_default().push(Instant::now());
    }

    pub fn record_success(&mut self, ip: &str) {
        self.failures.remove(ip);
    }

    fn prune(&mut self, ip: &str) {
        if let Some(v) = self.failures.get_mut(ip) {
            let cutoff = Instant::now() - WINDOW;
            v.retain(|t| *t > cutoff);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argon2id_roundtrip() {
        let hash = hash_password("correct horse battery staple").unwrap();
        assert!(hash.starts_with("$argon2id$"), "must be Argon2id PHC: {hash}");
        assert!(verify_password("correct horse battery staple", &hash));
        assert!(!verify_password("wrong password", &hash));
        assert!(!verify_password("anything", "not-a-hash"));
    }

    #[test]
    fn session_expiry_and_revoke() {
        let mut store = SessionStore::default();
        let (token, csrf) = store.create("admin", Duration::from_millis(30));
        let session = store.validate(&token).expect("session valid");
        assert_eq!(session.username, "admin");
        assert_eq!(session.csrf_token, csrf);
        assert_ne!(csrf, token, "csrf token is independent of session token");
        std::thread::sleep(Duration::from_millis(45));
        assert!(store.validate(&token).is_none(), "expired session must be rejected");
        let (token2, csrf2) = store.create("admin", Duration::from_secs(60));
        assert_ne!(csrf, csrf2, "each session gets a fresh csrf token");
        store.revoke(&token2);
        assert!(store.validate(&token2).is_none());
        assert_eq!(store.active_count(), 0);
    }

    #[test]
    fn rate_limiter_locks_after_max_failures() {
        let mut rl = LoginRateLimiter::default();
        for _ in 0..MAX_FAILURES {
            assert!(!rl.is_locked("192.168.1.9"));
            rl.record_failure("192.168.1.9");
        }
        assert!(rl.is_locked("192.168.1.9"));
        assert!(!rl.is_locked("192.168.1.10"), "lock is per-IP");
        rl.record_success("192.168.1.9");
        assert!(!rl.is_locked("192.168.1.9"));
    }

    #[test]
    fn csrf_token_check() {
        let mut store = SessionStore::default();
        let (token, csrf) = store.create("admin", Duration::from_secs(60));
        let session = store.validate(&token).unwrap();
        assert!(csrf_ok(&session, Some(&csrf)));
        assert!(!csrf_ok(&session, None), "missing header rejected");
        assert!(!csrf_ok(&session, Some("wrong")));
        assert!(!csrf_ok(&session, Some(&token)), "session token is not a csrf token");
    }

    #[test]
    fn session_store_is_bounded() {
        let mut store = SessionStore::default();
        for _ in 0..(MAX_SESSIONS + 20) {
            store.create("admin", Duration::from_secs(60));
        }
        assert_eq!(store.active_count(), MAX_SESSIONS);
    }

    #[test]
    fn rate_limiter_ip_map_is_bounded() {
        let mut rl = LoginRateLimiter::default();
        for i in 0..(MAX_TRACKED_IPS + 50) {
            rl.record_failure(&format!("10.0.{}.{}", i / 256, i % 256));
        }
        assert!(rl.failures.len() <= MAX_TRACKED_IPS);
    }

    #[test]
    fn constant_time_eq_basics() {
        assert!(constant_time_eq(b"admin", b"admin"));
        assert!(!constant_time_eq(b"admin", b"admln"));
        assert!(!constant_time_eq(b"admin", b"adminx"));
    }
}
