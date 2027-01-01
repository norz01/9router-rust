//! AWS credential resolution with caching.
//! Port of `internal/proxy/aws/credentials.go`.

use crate::Credentials;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

pub const REFRESH_LEAD_MS: Duration = Duration::from_secs(5 * 60);
pub const NO_EXPIRY_TTL: Duration = Duration::from_secs(60);
pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_REGION: &str = "us-east-1";

fn region_pattern() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^[a-z0-9][a-z0-9-]{0,30}$").unwrap())
}

fn profile_pattern() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^[\w@+.%: -]{1,64}$").unwrap())
}

/// CredentialMode is how a Bedrock connection supplies credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CredentialMode {
    Static,
    Profile,
}

impl std::fmt::Display for CredentialMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CredentialMode::Static => write!(f, "static"),
            CredentialMode::Profile => write!(f, "profile"),
        }
    }
}

/// StaticInput is the static-credential half of a connection's provider data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticInput {
    pub access_key_id: String,
    pub session_token: String,
}

/// ProfileInput is what the resolver needs to read one Bedrock connection.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ProfileInput {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: String,
    pub profile: String,
    pub region: String,
}

/// Resolved is usable AWS credentials plus the region to sign for.
#[derive(Clone, Debug)]
pub struct Resolved {
    pub credentials: Credentials,
    pub region: String,
    pub mode: CredentialMode,
    /// ExpiresAt is when this entry stops being trusted, or None for static keys.
    pub expires_at: Option<SystemTime>,
}

/// Loader resolves one AWS profile to credentials.
pub type Loader = Arc<
    dyn Fn(
            String,
        ) -> Pin<
            Box<dyn std::future::Future<Output = (Credentials, Option<SystemTime>, String)> + Send>,
        > + Sync
        + Send,
>;

struct CacheEntry {
    creds: Credentials,
    expires: SystemTime,
}

/// Resolver caches resolved profile credentials.
pub struct Resolver {
    load: Loader,
    env: Arc<dyn Fn(String) -> String + Sync + Send>,
    now: Arc<dyn Fn() -> SystemTime + Sync + Send>,
    cache: Mutex<HashMap<String, CacheEntry>>,
}

impl Resolver {
    pub fn new_with_loader(
        load: Loader,
        env: Arc<dyn Fn(String) -> String + Sync + Send>,
        now: Arc<dyn Fn() -> SystemTime + Sync + Send>,
    ) -> Self {
        Self {
            load,
            env,
            now,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn detect_mode(inp: &ProfileInput) -> CredentialMode {
        if inp.profile.trim().is_empty() {
            CredentialMode::Static
        } else {
            CredentialMode::Profile
        }
    }

    pub fn resolve_region(&self, inp: &ProfileInput) -> Result<String, String> {
        let candidates: Vec<(String, &str)> = vec![
            (inp.region.clone(), "the connection region setting"),
            (
                (self.env)("AWS_REGION".to_string()),
                "the AWS_REGION environment variable",
            ),
            (
                (self.env)("AWS_DEFAULT_REGION".to_string()),
                "the AWS_DEFAULT_REGION environment variable",
            ),
            (DEFAULT_REGION.to_string(), "the built-in default"),
        ];
        for (value, source) in candidates {
            if value.is_empty() {
                continue;
            }
            let region = value.trim();
            if !region_pattern().is_match(region) {
                return Err(format!(
                    "aws: invalid region {region:?} from {source}; a region looks like {:?}: \
                     lowercase letters, digits and hyphens only. It is used to build the Bedrock \
                     hostname, so anything else is rejected rather than sent to an unintended host",
                    "us-east-1"
                ));
            }
            return Ok(region.to_string());
        }
        Err("aws: no region could be resolved".to_string())
    }

    fn read_static(inp: &ProfileInput) -> Result<Credentials, String> {
        let access_key_id = inp.access_key_id.trim();
        let secret = inp.secret_access_key.trim();
        if access_key_id.is_empty() || secret.is_empty() {
            return Err(
                "aws: Bedrock static credentials are incomplete; set the AWS secret access key \
                 as the provider API key and the AWS access key id as the access key id, or \
                 set a profile to use a local AWS profile instead"
                    .to_string(),
            );
        }
        if access_key_id.starts_with("ASIA") && inp.session_token.trim().is_empty() {
            return Err(
                "aws: this looks like a temporary AWS access key (ASIA…) but no session token \
                 was provided; add one, or use a profile so credentials are resolved and \
                 refreshed automatically"
                    .to_string(),
            );
        }
        Ok(Credentials {
            access_key_id: access_key_id.to_string(),
            secret_access_key: secret.to_string(),
            session_token: inp.session_token.trim().to_string(),
        })
    }

    pub async fn resolve(&self, inp: ProfileInput) -> Result<Resolved, String> {
        let region = self.resolve_region(&inp)?;

        let mode = Self::detect_mode(&inp);
        if mode == CredentialMode::Static {
            let creds = Self::read_static(&inp)?;
            return Ok(Resolved {
                credentials: creds,
                region,
                mode,
                expires_at: None,
            });
        }

        let profile = inp.profile.trim();
        if !profile_pattern().is_match(profile) {
            return Err(format!(
                "aws: invalid AWS profile name {profile:?}; use the profile's name as \
                 it appears in ~/.aws/config or ~/.aws/credentials: letters, digits, spaces and \
                 %%_@+.%%: and a hyphen, up to 64 characters"
            ));
        }

        let creds_expires = self.resolve_profile(profile).await?;
        Ok(Resolved {
            credentials: creds_expires.0,
            region,
            mode,
            expires_at: Some(creds_expires.1),
        })
    }

    #[allow(clippy::collapsible_if)]
    async fn resolve_profile(&self, profile: &str) -> Result<(Credentials, SystemTime), String> {
        let key = format!("profile:{profile}");
        let now = (self.now)();

        // Check cache
        {
            let cache = self.cache.lock().unwrap();
            if let Some(entry) = cache.get(key.as_str()) {
                if entry.expires > now {
                    return Ok((entry.creds.clone(), entry.expires));
                }
            }
        }

        // Load profile
        let (creds, expiry) = self.load_profile(profile).await?;

        let trusted_until = expires_at_for(expiry, now);
        {
            let mut cache = self.cache.lock().unwrap();
            cache.insert(
                key,
                CacheEntry {
                    creds: creds.clone(),
                    expires: trusted_until,
                },
            );
        }

        Ok((creds, trusted_until))
    }

    async fn load_profile(
        &self,
        profile: &str,
    ) -> Result<(Credentials, Option<SystemTime>), String> {
        let load = self.load.clone();
        let profile = profile.to_string();
        let result = tokio::time::timeout(RESOLVE_TIMEOUT, (load)(profile.clone())).await;

        let (creds, expiry, err) = match result {
            Ok((c, e, err)) => (c, e, err),
            Err(_) => {
                return Err(format!(
                    "aws: resolving AWS profile {profile} timed out after {:?}",
                    RESOLVE_TIMEOUT
                ));
            }
        };

        if !err.is_empty() {
            return Err(format!(
                "aws: could not resolve AWS credentials for profile {profile}: {err}; \
                 if this profile uses IAM Identity Center, run: aws sso login --profile {profile}"
            ));
        }

        if creds.access_key_id.is_empty() || creds.secret_access_key.is_empty() {
            return Err(format!(
                "aws: AWS profile {profile} resolved without usable credentials; \
                 check that the profile exists in ~/.aws/config and grants Bedrock access"
            ));
        }

        Ok((creds, expiry))
    }
}

fn expires_at_for(expiry: Option<SystemTime>, now: SystemTime) -> SystemTime {
    match expiry {
        None => now + NO_EXPIRY_TTL,
        Some(e) => e - REFRESH_LEAD_MS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::time::SystemTime;

    struct StubLoader {
        creds: Credentials,
        expiry: Option<SystemTime>,
        err: String,
        calls: AtomicI64,
    }

    impl StubLoader {
        fn new() -> Self {
            Self {
                creds: Credentials {
                    access_key_id: String::new(),
                    secret_access_key: String::new(),
                    session_token: String::new(),
                },
                expiry: None,
                err: String::new(),
                calls: AtomicI64::new(0),
            }
        }
    }

    async fn call_loader(
        loader: &Arc<Mutex<StubLoader>>,
        _profile: String,
    ) -> (Credentials, Option<SystemTime>, String) {
        let l = loader.lock().unwrap();
        l.calls.fetch_add(1, Ordering::SeqCst);
        (l.creds.clone(), l.expiry, l.err.clone())
    }

    fn fixed_now(t: SystemTime) -> Arc<dyn Fn() -> SystemTime + Sync + Send> {
        Arc::new(move || t)
    }

    fn no_env() -> Arc<dyn Fn(String) -> String + Sync + Send> {
        Arc::new(|_| String::new())
    }

    fn env_from(pairs: HashMap<String, String>) -> Arc<dyn Fn(String) -> String + Sync + Send> {
        Arc::new(move |key: String| pairs.get(&key).cloned().unwrap_or_default())
    }

    #[tokio::test]
    async fn test_detect_mode() {
        let tests = vec![
            (
                "profile wins over stray static keys",
                ProfileInput {
                    access_key_id: "AKIAEXAMPLE".to_string(),
                    secret_access_key: "secret".to_string(),
                    session_token: String::new(),
                    profile: "prod".to_string(),
                    region: String::new(),
                },
                CredentialMode::Profile,
            ),
            (
                "a whitespace-only profile is not a profile",
                ProfileInput {
                    access_key_id: "AKIA".to_string(),
                    secret_access_key: "secret".to_string(),
                    session_token: String::new(),
                    profile: "   ".to_string(),
                    region: String::new(),
                },
                CredentialMode::Static,
            ),
            (
                "static keys alone",
                ProfileInput {
                    access_key_id: "AKIA".to_string(),
                    secret_access_key: "secret".to_string(),
                    session_token: String::new(),
                    profile: String::new(),
                    region: String::new(),
                },
                CredentialMode::Static,
            ),
        ];

        for (name, inp, want) in tests {
            let got = Resolver::detect_mode(&inp);
            assert_eq!(got, want, "DetectMode() for {name}");
        }
    }

    #[tokio::test]
    async fn test_resolve_region() {
        let now = SystemTime::now();
        let tests = vec![
            (
                "connection setting wins over the environment",
                ProfileInput {
                    region: "ap-southeast-3".to_string(),
                    ..Default::default()
                },
                HashMap::from([
                    ("AWS_REGION".to_string(), "eu-west-1".to_string()),
                    ("AWS_DEFAULT_REGION".to_string(), "us-west-2".to_string()),
                ]),
                Some("ap-southeast-3".to_string()),
                None::<String>,
            ),
            (
                "AWS_REGION beats AWS_DEFAULT_REGION",
                ProfileInput::default(),
                HashMap::from([
                    ("AWS_REGION".to_string(), "eu-west-1".to_string()),
                    ("AWS_DEFAULT_REGION".to_string(), "us-west-2".to_string()),
                ]),
                Some("eu-west-1".to_string()),
                None::<String>,
            ),
            (
                "falls back to the built-in default",
                ProfileInput::default(),
                HashMap::new(),
                Some(DEFAULT_REGION.to_string()),
                None::<String>,
            ),
            (
                "trims surrounding whitespace rather than failing",
                ProfileInput {
                    region: "  us-east-2  ".to_string(),
                    ..Default::default()
                },
                HashMap::new(),
                Some("us-east-2".to_string()),
                None::<String>,
            ),
            (
                "rejects a host-shaped region",
                ProfileInput {
                    region: "evil.com/x".to_string(),
                    ..Default::default()
                },
                HashMap::new(),
                None::<String>,
                Some("build the Bedrock hostname".to_string()),
            ),
            (
                "rejects uppercase, which no real region uses",
                ProfileInput {
                    region: "US-EAST-1".to_string(),
                    ..Default::default()
                },
                HashMap::new(),
                None::<String>,
                Some("lowercase letters, digits and hyphens".to_string()),
            ),
            (
                "rejects an over-long region",
                ProfileInput {
                    region: "a".repeat(40),
                    ..Default::default()
                },
                HashMap::new(),
                None::<String>,
                Some("invalid region".to_string()),
            ),
            (
                "names the environment as the source",
                ProfileInput::default(),
                HashMap::from([("AWS_REGION".to_string(), "not a region".to_string())]),
                None::<String>,
                Some("AWS_REGION environment variable".to_string()),
            ),
        ];

        for (name, inp, env, want, want_err) in tests {
            let loader = Arc::new(Mutex::new(StubLoader::new()));
            let r = Resolver::new_with_loader(
                Arc::new(move |profile: String| {
                    let loader = loader.clone();
                    Box::pin(async move { call_loader(&loader, profile).await })
                }),
                env_from(env),
                fixed_now(now),
            );
            let result = r.resolve_region(&inp);
            match (want_err, result) {
                (Some(err), Err(e)) => {
                    assert!(
                        e.contains(&err),
                        "ResolveRegion() error = {e}, want it to contain {err:?}"
                    );
                }
                (None, Ok(got)) => {
                    assert_eq!(got, want.unwrap(), "ResolveRegion() for {name}");
                }
                (Some(_), Ok(got)) => {
                    panic!("ResolveRegion() = {got:?}, want error");
                }
                (None, Err(e)) => {
                    panic!("ResolveRegion() error = {e}");
                }
            }
        }
    }

    #[tokio::test]
    async fn test_resolve_static() {
        let tests = vec![
            (
                "long-lived IAM key",
                ProfileInput {
                    access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
                    secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".to_string(),
                    session_token: String::new(),
                    profile: String::new(),
                    region: String::new(),
                },
                Credentials {
                    access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
                    secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".to_string(),
                    session_token: String::new(),
                },
                None::<String>,
            ),
            (
                "STS key with its session token",
                ProfileInput {
                    access_key_id: "ASIAIOSFODNN7EXAMPLE".to_string(),
                    secret_access_key: "secret".to_string(),
                    session_token: "FwoGZXIvYXdzEExample".to_string(),
                    profile: String::new(),
                    region: String::new(),
                },
                Credentials {
                    access_key_id: "ASIAIOSFODNN7EXAMPLE".to_string(),
                    secret_access_key: "secret".to_string(),
                    session_token: "FwoGZXIvYXdzEExample".to_string(),
                },
                None::<String>,
            ),
        ];

        for (name, inp, want, _) in tests {
            let loader = Arc::new(Mutex::new(StubLoader {
                err: "the static path must not reach the profile loader".to_string(),
                ..StubLoader::new()
            }));
            let r = Resolver::new_with_loader(
                Arc::new(move |profile: String| {
                    let loader = loader.clone();
                    Box::pin(async move { call_loader(&loader, profile).await })
                }),
                no_env(),
                fixed_now(SystemTime::now()),
            );
            let result = r.resolve(inp).await;
            assert!(result.is_ok(), "Resolve() error = {:?}", result.err());
            let got = result.unwrap();
            assert_eq!(got.credentials, want, "Credentials for {name}");
            assert_eq!(got.mode, CredentialMode::Static, "Mode for {name}");
            assert!(
                got.expires_at.is_none(),
                "ExpiresAt should be None for static keys"
            );
        }
    }

    #[tokio::test]
    async fn test_resolve_static_errors() {
        let tests = vec![
            (
                "temporary key without a session token is unusable",
                ProfileInput {
                    access_key_id: "ASIAIOSFODNN7EXAMPLE".to_string(),
                    secret_access_key: "secret".to_string(),
                    session_token: String::new(),
                    profile: String::new(),
                    region: String::new(),
                },
                "temporary AWS access key",
            ),
            (
                "missing secret",
                ProfileInput {
                    access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
                    secret_access_key: String::new(),
                    session_token: String::new(),
                    profile: String::new(),
                    region: String::new(),
                },
                "static credentials are incomplete",
            ),
            (
                "missing key id",
                ProfileInput {
                    access_key_id: String::new(),
                    secret_access_key: "secret".to_string(),
                    session_token: String::new(),
                    profile: String::new(),
                    region: String::new(),
                },
                "static credentials are incomplete",
            ),
        ];

        for (_name, inp, want_err) in tests {
            let loader = Arc::new(Mutex::new(StubLoader {
                err: "the static path must not reach the profile loader".to_string(),
                ..StubLoader::new()
            }));
            let r = Resolver::new_with_loader(
                Arc::new(move |profile: String| {
                    let loader = loader.clone();
                    Box::pin(async move { call_loader(&loader, profile).await })
                }),
                no_env(),
                fixed_now(SystemTime::now()),
            );
            let result = r.resolve(inp).await;
            assert!(result.is_err(), "Resolve() succeeded, want error");
            let err = result.unwrap_err();
            assert!(
                err.contains(want_err),
                "error = {err}, want it to contain {want_err:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_resolve_static_is_not_cached() {
        let now = SystemTime::now();
        let loader = Arc::new(Mutex::new(StubLoader::new()));
        let r = Resolver::new_with_loader(
            Arc::new(move |profile: String| {
                let loader = loader.clone();
                Box::pin(async move { call_loader(&loader, profile).await })
            }),
            no_env(),
            fixed_now(now),
        );

        let first = r
            .resolve(ProfileInput {
                access_key_id: "AKIA1".to_string(),
                secret_access_key: "old".to_string(),
                session_token: String::new(),
                profile: String::new(),
                region: String::new(),
            })
            .await
            .unwrap();
        let second = r
            .resolve(ProfileInput {
                access_key_id: "AKIA1".to_string(),
                secret_access_key: "new".to_string(),
                session_token: String::new(),
                profile: String::new(),
                region: String::new(),
            })
            .await
            .unwrap();
        assert_ne!(
            first.credentials.secret_access_key, second.credentials.secret_access_key,
            "Resolve() served a rotated static secret from cache"
        );
    }

    #[tokio::test]
    async fn test_resolve_profile() {
        let now = SystemTime::now();
        let expiry = now + Duration::from_secs(2 * 3600);
        let loader = Arc::new(Mutex::new(StubLoader {
            creds: Credentials {
                access_key_id: "ASIAFROMSSO".to_string(),
                secret_access_key: "secret".to_string(),
                session_token: "token".to_string(),
            },
            expiry: Some(expiry),
            err: String::new(),
            calls: AtomicI64::new(0),
        }));
        let r = Resolver::new_with_loader(
            Arc::new(move |profile: String| {
                let loader = loader.clone();
                Box::pin(async move { call_loader(&loader, profile).await })
            }),
            no_env(),
            fixed_now(now),
        );

        let got = r
            .resolve(ProfileInput {
                access_key_id: String::new(),
                secret_access_key: String::new(),
                session_token: String::new(),
                profile: "prod".to_string(),
                region: "eu-central-1".to_string(),
            })
            .await
            .unwrap();

        assert_eq!(got.mode, CredentialMode::Profile, "Mode");
        assert_eq!(
            got.credentials.access_key_id, "ASIAFROMSSO",
            "Credentials access_key_id"
        );
        assert_eq!(
            got.credentials.session_token, "token",
            "Credentials session_token"
        );
        assert_eq!(got.region, "eu-central-1", "Region");

        let want = expiry - REFRESH_LEAD_MS;
        assert!(
            got.expires_at.unwrap().duration_since(want).unwrap() < Duration::from_secs(1),
            "ExpiresAt = {:?}, want {:?}",
            got.expires_at,
            want
        );
    }
}
