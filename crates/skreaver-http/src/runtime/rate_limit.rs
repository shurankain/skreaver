//! # Rate Limiting
//!
//! This module provides rate limiting middleware for the HTTP runtime,
//! protecting against abuse and ensuring fair usage of agent resources.
//!
//! Three limits apply:
//! - per client IP and global, checked by [`rate_limit_middleware`] before authentication
//! - per authenticated user, checked by the authentication middleware once the caller is known

use axum::{
    Json,
    extract::{ConnectInfo, Request, State},
    http::{HeaderValue, StatusCode, header::RETRY_AFTER},
    middleware::Next,
    response::{IntoResponse, Response},
};
use governor::{
    Quota, RateLimiter,
    clock::{Clock, DefaultClock},
    state::{InMemoryState, NotKeyed, keyed::DefaultKeyedStateStore},
};
use serde::Serialize;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use tokio::sync::RwLock;

/// Rate limiter for global requests
pub type GlobalRateLimiter = RateLimiter<NotKeyed, InMemoryState, DefaultClock>;

/// Rate limiter for per-IP requests
pub type IpRateLimiter = RateLimiter<IpAddr, DefaultKeyedStateStore<IpAddr>, DefaultClock>;

/// Number of IP checks between two sweeps of stale per-IP limiter state
const IP_LIMITER_CLEANUP_INTERVAL: u64 = 10_000;

/// Rate limiting configuration with compile-time guarantees of non-zero values
#[derive(Debug, Clone)]
pub struct RateLimitConfig {
    /// Maximum requests per minute globally (guaranteed non-zero)
    pub global_rpm: NonZeroU32,
    /// Maximum requests per minute per IP (guaranteed non-zero)
    pub per_ip_rpm: NonZeroU32,
    /// Maximum requests per minute per authenticated user (guaranteed non-zero)
    pub per_user_rpm: NonZeroU32,
    /// Maximum number of user limiters to keep in memory (prevents DoS via memory exhaustion)
    pub max_user_limiters: usize,
    /// Time after which inactive user limiters are cleaned up
    pub user_limiter_ttl_secs: u64,
}

impl RateLimitConfig {
    /// Create a new rate limit configuration with type-safe non-zero values
    pub const fn new(
        global_rpm: NonZeroU32,
        per_ip_rpm: NonZeroU32,
        per_user_rpm: NonZeroU32,
    ) -> Self {
        Self {
            global_rpm,
            per_ip_rpm,
            per_user_rpm,
            max_user_limiters: 10000,    // Default max users
            user_limiter_ttl_secs: 3600, // 1 hour default
        }
    }

    /// Create with custom user limiter bounds
    pub const fn with_user_bounds(
        global_rpm: NonZeroU32,
        per_ip_rpm: NonZeroU32,
        per_user_rpm: NonZeroU32,
        max_user_limiters: usize,
        user_limiter_ttl_secs: u64,
    ) -> Self {
        Self {
            global_rpm,
            per_ip_rpm,
            per_user_rpm,
            max_user_limiters,
            user_limiter_ttl_secs,
        }
    }
}

// MEDIUM-39: Safe const initialization for NonZeroU32 values
// These constants are verified at compile time, eliminating the need for unsafe
const DEFAULT_GLOBAL_RPM: NonZeroU32 = match NonZeroU32::new(1000) {
    Some(v) => v,
    None => panic!("DEFAULT_GLOBAL_RPM must be non-zero"),
};

const DEFAULT_PER_IP_RPM: NonZeroU32 = match NonZeroU32::new(60) {
    Some(v) => v,
    None => panic!("DEFAULT_PER_IP_RPM must be non-zero"),
};

const DEFAULT_PER_USER_RPM: NonZeroU32 = match NonZeroU32::new(120) {
    Some(v) => v,
    None => panic!("DEFAULT_PER_USER_RPM must be non-zero"),
};

impl Default for RateLimitConfig {
    fn default() -> Self {
        // MEDIUM-39: Use safe const values instead of unsafe { new_unchecked() }
        Self {
            global_rpm: DEFAULT_GLOBAL_RPM, // 1000 requests per minute globally
            per_ip_rpm: DEFAULT_PER_IP_RPM, // 60 requests per minute per IP
            per_user_rpm: DEFAULT_PER_USER_RPM, // 120 requests per minute per authenticated user
            max_user_limiters: 10000,       // SECURITY: Limit to prevent memory exhaustion DoS
            user_limiter_ttl_secs: 3600,    // Clean up after 1 hour of inactivity
        }
    }
}

/// User priority tiers for eviction (HIGH-6)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum UserPriority {
    /// Suspicious users - frequent rate limit violations (lowest priority, evict first)
    Suspicious = 0,
    /// Free tier users - normal usage
    Free = 1,
    /// System or internal users (highest priority, preserve longest)
    System = 2,
}

/// Entry tracking a user rate limiter with last access time and priority
struct UserLimiterEntry {
    limiter: Arc<GlobalRateLimiter>,
    last_access: Instant,
    priority: UserPriority,
    /// Track rate limit violations for priority adjustment (HIGH-6)
    violation_count: u32,
}

/// Rate limiting state
///
/// SECURITY: User limiters are bounded to prevent memory exhaustion DoS attacks.
/// Entries expire after `user_limiter_ttl_secs` of inactivity and are evicted
/// when the map exceeds `max_user_limiters`. Per-IP state is swept periodically
/// so it only holds addresses seen within the current quota window.
pub struct RateLimitState {
    pub global_limiter: GlobalRateLimiter,
    pub ip_limiter: IpRateLimiter,
    user_limiters: Arc<RwLock<HashMap<String, UserLimiterEntry>>>,
    ip_checks: AtomicU64,
    pub config: RateLimitConfig,
}

/// Rate limit error response
#[derive(Debug, Serialize)]
pub struct RateLimitError {
    pub error: String,
    pub message: String,
    pub retry_after: u64, // Seconds until next request is allowed
}

impl RateLimitError {
    fn new(error: &str, message: &str, retry_after: u64) -> Self {
        Self {
            error: error.to_string(),
            message: message.to_string(),
            retry_after,
        }
    }
}

impl IntoResponse for RateLimitError {
    fn into_response(self) -> Response {
        // Clients should wait at least one second before retrying
        let retry_after = HeaderValue::from(self.retry_after.max(1));
        let mut response = (StatusCode::TOO_MANY_REQUESTS, Json(self)).into_response();
        response.headers_mut().insert(RETRY_AFTER, retry_after);
        response
    }
}

fn record_rate_limited(limit_type: &str) {
    if let Some(registry) = skreaver_observability::get_metrics_registry() {
        registry
            .core_metrics()
            .security_rate_limit_exceeded_total
            .with_label_values(&[limit_type])
            .inc();
    }
}

impl RateLimitState {
    /// Create a new rate limit state with the given configuration
    ///
    /// This method cannot panic because RateLimitConfig guarantees non-zero values
    /// through the type system (using NonZeroU32).
    pub fn new(config: RateLimitConfig) -> Self {
        // Create quota for global rate limiting (guaranteed non-zero by type)
        let global_quota = Quota::per_minute(config.global_rpm);
        let global_limiter = RateLimiter::direct(global_quota);

        // Create quota for per-IP rate limiting (guaranteed non-zero by type)
        let ip_quota = Quota::per_minute(config.per_ip_rpm);
        let ip_limiter = RateLimiter::keyed(ip_quota);

        Self {
            global_limiter,
            ip_limiter,
            user_limiters: Arc::new(RwLock::new(HashMap::new())),
            ip_checks: AtomicU64::new(0),
            config,
        }
    }

    /// Get or create a rate limiter for a specific user
    ///
    /// SECURITY: This method enforces bounds on the user limiter map to prevent
    /// memory exhaustion DoS attacks. When the map exceeds `max_user_limiters`,
    /// expired entries are cleaned up. If still over limit, oldest entries are evicted.
    async fn get_user_limiter(&self, user_id: &str) -> Arc<GlobalRateLimiter> {
        let mut user_limiters = self.user_limiters.write().await;

        // Check if entry exists and update access time
        if let Some(entry) = user_limiters.get_mut(user_id) {
            entry.last_access = Instant::now();
            return Arc::clone(&entry.limiter);
        }

        // SECURITY: Enforce maximum user limiters to prevent memory exhaustion
        if user_limiters.len() >= self.config.max_user_limiters {
            // First, try to clean up expired entries
            let ttl = std::time::Duration::from_secs(self.config.user_limiter_ttl_secs);
            let now = Instant::now();
            user_limiters.retain(|_, entry| now.duration_since(entry.last_access) < ttl);

            // If still at capacity, evict with priority-based strategy (HIGH-6)
            if user_limiters.len() >= self.config.max_user_limiters {
                // Find and remove 10% of entries using priority-based eviction
                // Priority order: Suspicious > Free > System (evict lower priority first)
                let to_remove = (self.config.max_user_limiters / 10).max(1);
                let mut entries: Vec<_> = user_limiters
                    .iter()
                    .map(|(k, v)| (k.clone(), v.priority, v.last_access, v.violation_count))
                    .collect();

                // Sort by: priority (ascending = evict Suspicious first), then by last_access (oldest first)
                entries.sort_by_key(|(_, priority, last_access, _)| (*priority, *last_access));

                // Collect keys to remove
                let keys_to_remove: Vec<String> = entries
                    .into_iter()
                    .take(to_remove)
                    .map(|(key, _, _, _)| key)
                    .collect();

                // Count evictions by priority for logging
                let mut suspicious_evicted = 0;
                let mut free_evicted = 0;
                let mut system_evicted = 0;

                for key in &keys_to_remove {
                    if let Some(entry) = user_limiters.get(key) {
                        match entry.priority {
                            UserPriority::Suspicious => suspicious_evicted += 1,
                            UserPriority::Free => free_evicted += 1,
                            UserPriority::System => system_evicted += 1,
                        }
                    }
                    user_limiters.remove(key);
                }

                tracing::warn!(
                    "Rate limiter map at capacity ({}), evicted {} entries (suspicious: {}, free: {}, system: {})",
                    self.config.max_user_limiters,
                    to_remove,
                    suspicious_evicted,
                    free_evicted,
                    system_evicted
                );
            }
        }

        // Create new limiter entry with priority detection (HIGH-6)
        let quota = Quota::per_minute(self.config.per_user_rpm);

        // Determine initial priority based on user_id patterns
        let priority = if user_id.starts_with("system:") || user_id.starts_with("internal:") {
            UserPriority::System
        } else {
            UserPriority::Free
        };

        let entry = UserLimiterEntry {
            limiter: Arc::new(RateLimiter::direct(quota)),
            last_access: Instant::now(),
            priority,
            violation_count: 0,
        };
        let limiter = Arc::clone(&entry.limiter);
        user_limiters.insert(user_id.to_string(), entry);

        limiter
    }

    /// Clean up expired user limiters (called periodically)
    pub async fn cleanup_expired_limiters(&self) {
        let mut user_limiters = self.user_limiters.write().await;
        let ttl = std::time::Duration::from_secs(self.config.user_limiter_ttl_secs);
        let now = Instant::now();
        let before = user_limiters.len();

        user_limiters.retain(|_, entry| now.duration_since(entry.last_access) < ttl);

        let removed = before - user_limiters.len();
        if removed > 0 {
            tracing::debug!("Cleaned up {} expired user rate limiters", removed);
        }
    }

    /// Check the per-IP limit, when the client address is known, and the global limit
    ///
    /// The per-IP limit is checked first, so a single address cannot use up
    /// the global quota once it is over its own limit.
    pub fn check_ip(&self, client_ip: Option<IpAddr>) -> Result<(), RateLimitError> {
        let checks = self.ip_checks.fetch_add(1, Ordering::Relaxed) + 1;
        if checks % IP_LIMITER_CLEANUP_INTERVAL == 0 {
            self.ip_limiter.retain_recent();
            self.ip_limiter.shrink_to_fit();
        }

        if let Some(client_ip) = client_ip
            && let Err(not_until) = self.ip_limiter.check_key(&client_ip)
        {
            record_rate_limited("ip");
            return Err(RateLimitError::new(
                "ip_rate_limit_exceeded",
                "IP rate limit exceeded. Please try again later.",
                not_until
                    .wait_time_from(DefaultClock::default().now())
                    .as_secs(),
            ));
        }

        if let Err(not_until) = self.global_limiter.check() {
            record_rate_limited("global");
            return Err(RateLimitError::new(
                "global_rate_limit_exceeded",
                "Global rate limit exceeded. Please try again later.",
                not_until
                    .wait_time_from(DefaultClock::default().now())
                    .as_secs(),
            ));
        }

        Ok(())
    }

    /// Check the per-user limit for an authenticated principal
    pub async fn check_user(&self, user_id: &str) -> Result<(), RateLimitError> {
        let user_limiter = self.get_user_limiter(user_id).await;
        let Err(not_until) = user_limiter.check() else {
            return Ok(());
        };

        record_rate_limited("user");

        // HIGH-6: Track violations and downgrade priority for repeat offenders
        {
            let mut user_limiters = self.user_limiters.write().await;
            if let Some(entry) = user_limiters.get_mut(user_id) {
                entry.violation_count = entry.violation_count.saturating_add(1);

                // Downgrade to Suspicious after 5 violations
                if entry.violation_count >= 5 && entry.priority != UserPriority::System {
                    entry.priority = UserPriority::Suspicious;
                    tracing::info!(
                        "User {} downgraded to Suspicious priority after {} violations",
                        user_id,
                        entry.violation_count
                    );
                }
            }
        }

        Err(RateLimitError::new(
            "user_rate_limit_exceeded",
            "User rate limit exceeded. Please try again later.",
            not_until
                .wait_time_from(DefaultClock::default().now())
                .as_secs(),
        ))
    }
}

/// Create a configured rate limit state
pub fn create_rate_limit_state(config: RateLimitConfig) -> Arc<RateLimitState> {
    Arc::new(RateLimitState::new(config))
}

/// Middleware that enforces the per-IP and global rate limits
///
/// The client address comes from axum's [`ConnectInfo`], which is only present
/// when the server is started with
/// `into_make_service_with_connect_info::<SocketAddr>()`. Without it the
/// per-IP limit is skipped and only the global limit applies. Forwarding
/// headers such as `X-Forwarded-For` are deliberately not trusted, since any
/// client can set them.
///
/// The state is also stored in request extensions, so the authentication
/// middleware can apply the per-user limit once the caller is known.
pub async fn rate_limit_middleware(
    State(state): State<Arc<RateLimitState>>,
    mut request: Request,
    next: Next,
) -> Response {
    let client_ip = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip());

    if let Err(error) = state.check_ip(client_ip) {
        return error.into_response();
    }

    request.extensions_mut().insert(state);
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    /// Two requests per minute per IP and per user
    fn tight_config() -> RateLimitConfig {
        RateLimitConfig::new(
            NonZeroU32::new(100).unwrap(),
            NonZeroU32::new(2).unwrap(),
            NonZeroU32::new(2).unwrap(),
        )
    }

    #[tokio::test]
    async fn test_rate_limit_creation() {
        let config = RateLimitConfig::new(
            NonZeroU32::new(100).unwrap(),
            NonZeroU32::new(10).unwrap(),
            NonZeroU32::new(20).unwrap(),
        );

        let state = RateLimitState::new(config);

        // Test successful request
        let client_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
        assert!(state.check_ip(Some(client_ip)).is_ok());
        assert!(state.check_user("test-user").await.is_ok());
    }

    #[test]
    fn test_ip_limit_is_enforced_per_address() {
        let state = RateLimitState::new(tight_config());
        let first = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
        let second = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));

        assert!(state.check_ip(Some(first)).is_ok());
        assert!(state.check_ip(Some(first)).is_ok());
        let error = state.check_ip(Some(first)).unwrap_err();
        assert_eq!(error.error, "ip_rate_limit_exceeded");

        // Other addresses keep their own quota
        assert!(state.check_ip(Some(second)).is_ok());
    }

    #[test]
    fn test_unknown_address_skips_ip_limit() {
        let state = RateLimitState::new(tight_config());
        for _ in 0..10 {
            assert!(state.check_ip(None).is_ok());
        }
    }

    #[test]
    fn test_global_limit_is_enforced() {
        let config = RateLimitConfig::new(
            NonZeroU32::new(3).unwrap(),
            NonZeroU32::new(100).unwrap(),
            NonZeroU32::new(100).unwrap(),
        );
        let state = RateLimitState::new(config);

        for _ in 0..3 {
            assert!(state.check_ip(None).is_ok());
        }
        let error = state.check_ip(None).unwrap_err();
        assert_eq!(error.error, "global_rate_limit_exceeded");
    }

    #[tokio::test]
    async fn test_user_limit_is_enforced() {
        let state = RateLimitState::new(tight_config());

        assert!(state.check_user("alice").await.is_ok());
        assert!(state.check_user("alice").await.is_ok());
        let error = state.check_user("alice").await.unwrap_err();
        assert_eq!(error.error, "user_rate_limit_exceeded");

        // Other users keep their own quota
        assert!(state.check_user("bob").await.is_ok());
    }

    #[test]
    fn test_rate_limit_error_response() {
        let response =
            RateLimitError::new("ip_rate_limit_exceeded", "slow down", 0).into_response();

        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[RETRY_AFTER], "1");
    }

    #[test]
    fn test_config_type_safety() {
        // This test verifies that RateLimitConfig requires NonZeroU32 at compile time
        let config = RateLimitConfig::new(
            NonZeroU32::new(1000).unwrap(),
            NonZeroU32::new(60).unwrap(),
            NonZeroU32::new(120).unwrap(),
        );

        assert_eq!(config.global_rpm.get(), 1000);
        assert_eq!(config.per_ip_rpm.get(), 60);
        assert_eq!(config.per_user_rpm.get(), 120);

        // Default config should also have non-zero values
        let default_config = RateLimitConfig::default();
        assert_eq!(default_config.global_rpm.get(), 1000);
        assert_eq!(default_config.per_ip_rpm.get(), 60);
        assert_eq!(default_config.per_user_rpm.get(), 120);
    }

    #[tokio::test]
    async fn test_user_limiter_creation() {
        let config = RateLimitConfig::default();
        let state = RateLimitState::new(config);

        // Create a user limiter
        let user_limiter = state.get_user_limiter("test-user").await;

        // Should be able to make a request
        assert!(user_limiter.check().is_ok());
    }

    #[tokio::test]
    async fn test_user_limiter_bounds() {
        // SECURITY: Test that user limiters are bounded
        let config = RateLimitConfig::with_user_bounds(
            NonZeroU32::new(1000).unwrap(),
            NonZeroU32::new(60).unwrap(),
            NonZeroU32::new(120).unwrap(),
            5, // Only allow 5 user limiters
            1, // 1 second TTL for testing
        );
        let state = RateLimitState::new(config);

        // Create 5 user limiters (at limit)
        for i in 0..5 {
            let _ = state.get_user_limiter(&format!("user-{}", i)).await;
        }

        // Creating 6th should evict oldest
        let _ = state.get_user_limiter("user-new").await;

        // Verify we didn't exceed the limit
        let limiters = state.user_limiters.read().await;
        assert!(
            limiters.len() <= 5,
            "User limiters should be bounded at max_user_limiters"
        );
    }

    #[tokio::test]
    async fn test_user_limiter_cleanup() {
        let config = RateLimitConfig::with_user_bounds(
            NonZeroU32::new(1000).unwrap(),
            NonZeroU32::new(60).unwrap(),
            NonZeroU32::new(120).unwrap(),
            100,
            0, // 0 second TTL - everything expires immediately
        );
        let state = RateLimitState::new(config);

        // Create a user limiter
        let _ = state.get_user_limiter("test-user").await;

        // Wait a tiny bit
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;

        // Cleanup should remove the expired entry
        state.cleanup_expired_limiters().await;

        let limiters = state.user_limiters.read().await;
        assert!(limiters.is_empty(), "Expired limiters should be cleaned up");
    }
}
