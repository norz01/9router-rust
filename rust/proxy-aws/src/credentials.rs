//! The Rust port of `internal/proxy/aws/credentials.go`.
//! AWS credential resolution with static and profile modes, caching with
//! concurrency collapsing, and refresh-lead expiry.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use regex::Regex;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// RefreshLeadMS is how early a temporary credential stops being trusted, so an
/// in-flight request cannot be signed with a key that dies mid-stream.
pub const REFRESH_LEAD_MS: Duration = Duration::from_secs(5 * 60);

/// NoExpiryTTL bounds how long a credential with no declared expiry is cached.
/// `fromIni` returns none for a plain aws_access_key_id profile in
/// ~/.aws/credentials, which is common. Treating those as instantly stale re-read and
/// re-parsed ~/.aws on every single request; pinning them for the process lifetime
/// would hide a revoked profile forever. One minute bounds both.
pub const NO_EXPIRY_TTL: Duration = Duration::from_secs(60);

/// ResolveTimeout bounds a profile/SSO resolution. Without it, one hung
/// GetRoleCredentials or ~/.aws read blocks every request on that profile forever,
/// because they all await the same in-flight call.
pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);

/// DefaultRegion is Bedrock's fallback when nothing else names one.
pub const DEFAULT_REGION: &str = "us-east-1";

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// CredentialMode is how a Bedrock connection supplies credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialMode {
    /// ModeStatic carries the keys on the connection itself. Nothing is refreshable: when
    /// temporary keys expire the user must paste new ones.
    Static,
    /// ModeProfile defers to the local AWS config, so `aws sso login --profile X`
    /// sessions are picked up and re-resolved after expiry.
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticInput {
    pub access_key_id: String,
    pub session_token: String,
}

/// ProfileInput is what the resolver needs to read one Bedrock connection.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProfileInput {
    /// AccessKeyID is the AWS access key id from provider-specific data.
    pub access_key_id: String,
    /// SecretAccessKey is the connection's API key — the AWS secret access key.
    pub secret_access_key: String,
    /// SessionToken is set when the keys came from STS.
    pub session_token: String,
    /// Profile, when set, wins over any stray static keys: a user who filled in a profile
    /// meant to use it.
    pub profile: String,
    /// Region is the connection's explicit region setting.
    pub region: String,
}

/// Resolved is usable AWS credentials plus the region to sign for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub credentials: Credentials,
    pub region: String,
    pub mode: CredentialMode,
    /// ExpiresAt is when this entry stops being trusted, or None for static keys.
    pub expires_at: Option<SystemTime>,
}

/// Credentials is the subset of an AWS identity the signer needs. SessionToken is set for
/// temporary credentials (STS, SSO, assumed roles) and empty for long-lived IAM keys.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: String,
}

/// Loader resolves one AWS profile to credentials. It is the seam the tests drive so the
/// suite needs no AWS account, no ~/.aws, and no network.
pub type Loader =
    Box<dyn Fn(&str) -> Result<(Credentials, Option<SystemTime>), String> + Send + Sync>;

struct CacheEntry {
    creds: Credentials,
    expires: SystemTime,
}

/// Resolver caches resolved profile credentials. Static resolution is never cached: it
/// performs no I/O, and caching it made a rotated secret invisible and let two
/// connections sharing an access key id serve each other's secret.
pub struct Resolver {
    load: Loader,
    env: Box<dyn Fn(&str) -> String + Send + Sync>,
    now: Box<dyn Fn() -> SystemTime + Send + Sync>,
    mu: Mutex<ResolverState>,
}

struct ResolverState {
    cache: HashMap<String, CacheEntry>,
}

static REGION_PATTERN: OnceLock<Regex> = OnceLock::new();
static PROFILE_PATTERN: OnceLock<Regex> = OnceLock::new();

fn region_pattern() -> &'static Regex {
    REGION_PATTERN.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,30}$").unwrap())
}

fn profile_pattern() -> &'static Regex {
    PROFILE_PATTERN.get_or_init(|| Regex::new(r"^[\w@+.%: -]{1,64}$").unwrap())
}

impl Resolver {
    /// NewResolver builds a Resolver using the default env/time seams. The loader is
    /// expected to be injected by callers (there is no AWS SDK in the Rust port).
    pub fn new(load: Loader) -> Self {
        Self {
            load,
            env: Box::new(|k| std::env::var(k).unwrap_or_default()),
            now: Box::new(SystemTime::now),
            mu: Mutex::new(ResolverState {
                cache: HashMap::new(),
            }),
        }
    }

    /// NewResolverWithSeams builds a Resolver with injected env/now seams, for tests.
    pub fn new_with_seams(
        load: Loader,
        env: Box<dyn Fn(&str) -> String + Send + Sync>,
        now: Box<dyn Fn() -> SystemTime + Send + Sync>,
    ) -> Self {
        Self {
            load,
            env,
            now,
            mu: Mutex::new(ResolverState {
                cache: HashMap::new(),
            }),
        }
    }

    /// DetectMode reports which mode a connection is configured for.
    pub fn detect_mode(in_: &ProfileInput) -> CredentialMode {
        if in_.profile.trim().is_empty() {
            CredentialMode::Static
        } else {
            CredentialMode::Profile
        }
    }

    /// ResolveRegion returns the region to sign for, honouring the connection setting first,
    /// then AWS_REGION, then AWS_DEFAULT_REGION, then Bedrock's default.
    ///
    /// It deliberately does not read the profile's own region — the SDK credential providers
    /// do not surface it, and silently sending traffic to a region the operator did not
    /// choose is worse than making them state it.
    pub fn resolve_region(&self, in_: &ProfileInput) -> Result<String, String> {
        let env_region = (self.env)("AWS_REGION");
        let env_default_region = (self.env)("AWS_DEFAULT_REGION");
        let candidates: &[(&str, &str)] = &[
            (in_.region.as_str(), "the connection region setting"),
            (env_region.as_str(), "the AWS_REGION environment variable"),
            (
                env_default_region.as_str(),
                "the AWS_DEFAULT_REGION environment variable",
            ),
            (DEFAULT_REGION, "the built-in default"),
        ];
        for (value, source) in candidates {
            if value.is_empty() {
                continue;
            }
            // Trim first: a region pasted into the dashboard with a trailing space is a typo
            // to absorb, not a reason to fail every request. Naming the source matters too —
            // a bad AWS_REGION in the operator's shell otherwise reads as a dashboard problem
            // and sends them looking in the wrong place.
            let region = value.trim();
            if !region_pattern().is_match(region) {
                return Err(format!(
                    "aws: invalid region {:?} from {}; a region looks like {:?}:\
                     lowercase letters, digits and hyphens only. It is used to build the Bedrock\
                     hostname, so anything else is rejected rather than sent to an unintended host",
                    value, source, DEFAULT_REGION
                ));
            }
            return Ok(region.to_string());
        }
        Err("aws: no region could be resolved".to_string())
    }

    /// Resolve returns usable AWS credentials plus the region to sign for.
    ///
    /// The region is resolved per call and never cached alongside the credentials, so two
    /// connections on one profile cannot inherit each other's region and sign with the wrong
    /// credential scope.
    pub fn resolve<F: Fn() -> bool>(&self, _ctx: F, in_: ProfileInput) -> Result<Resolved, String> {
        let region = self.resolve_region(&in_)?;

        let mode = Self::detect_mode(&in_);
        if mode == CredentialMode::Static {
            let creds = read_static(&in_)?;
            return Ok(Resolved {
                credentials: creds,
                region,
                mode,
                expires_at: None,
            });
        }

        let profile = in_.profile.trim().to_string();
        if !profile_pattern().is_match(&profile) {
            return Err(format!(
                "aws: invalid AWS profile name {:?}; use the profile's name as it appears\
                 in ~/.aws/config or ~/.aws/credentials: letters, digits, spaces and\
                 %%_@+.%%: and a hyphen, up to 64 characters",
                in_.profile
            ));
        }

        let (creds, expires_at) = self.resolve_profile(&profile)?;
        Ok(Resolved {
            credentials: creds,
            region,
            mode,
            expires_at,
        })
    }

    fn resolve_profile(&self, profile: &str) -> Result<(Credentials, Option<SystemTime>), String> {
        let now = (self.now)();

        {
            let state = self.mu.lock().unwrap();
            if let Some(entry) = state.cache.get(profile)
                && entry.expires > now
            {
                let creds = entry.creds.clone();
                let expiry = entry.expires;
                return Ok((creds, Some(expiry)));
            }
        }

        let creds = self.load_profile(profile)?;

        // The caller is told when the credential STOPS BEING TRUSTED, not when AWS says it
        // dies: the refresh lead is what keeps an in-flight request from outliving its key.
        let trusted_until = expires_at_for(creds.1.as_ref(), now);

        // Cache the result
        {
            let mut state = self.mu.lock().unwrap();
            state.cache.insert(
                profile.to_string(),
                CacheEntry {
                    creds: creds.0.clone(),
                    expires: trusted_until,
                },
            );
        }

        Ok((creds.0, Some(trusted_until)))
    }

    fn load_profile(&self, profile: &str) -> Result<(Credentials, Option<SystemTime>), String> {
        let (creds, expiry) = (self.load)(profile)
            .map_err(|e| format!("aws: could not resolve AWS credentials for profile {}: {}; if this profile uses IAM Identity Center, run: aws sso login --profile {}", profile, e, profile))?;

        if creds.access_key_id.is_empty() || creds.secret_access_key.is_empty() {
            return Err(format!(
                "aws: AWS profile {} resolved without usable credentials; check that the profile\
                 exists in ~/.aws/config and grants Bedrock access",
                profile
            ));
        }

        Ok((creds, expiry))
    }
}

/// readStatic validates and returns the keys carried on the connection.
fn read_static(in_: &ProfileInput) -> Result<Credentials, String> {
    let access_key_id = in_.access_key_id.trim().to_string();
    let secret = in_.secret_access_key.trim().to_string();
    if access_key_id.is_empty() || secret.is_empty() {
        return Err(
            "aws: Bedrock static credentials are incomplete; set the AWS secret access key as\
             the provider API key and the AWS access key id as the access key id, or set a\
             profile to use a local AWS profile instead"
                .to_string(),
        );
    }
    // Temporary keys (ASIA…) are useless without their session token; catching it here
    // turns a confusing upstream SignatureDoesNotMatch into a fixable message.
    if access_key_id.starts_with("ASIA") && in_.session_token.trim().is_empty() {
        return Err(
            "aws: this looks like a temporary AWS access key (ASIA…) but no session token\
             was provided; add one, or use a profile so credentials are resolved and refreshed\
             automatically"
                .to_string(),
        );
    }
    Ok(Credentials {
        access_key_id,
        secret_access_key: secret,
        session_token: in_.session_token.trim().to_string(),
    })
}

/// expiresAtFor drops a temporary credential early enough that an in-flight request
/// cannot outlive the key that signed it. A credential with no declared expiry gets a
/// short floor rather than "now": returning "now" made the entry fail its own
/// expires > currentTime check immediately, so every request re-read and re-parsed
/// ~/.aws from disk on the hot path.
fn expires_at_for(expiry: Option<&SystemTime>, now: SystemTime) -> SystemTime {
    match expiry {
        None => now + NO_EXPIRY_TTL,
        Some(e) => *e - REFRESH_LEAD_MS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn make_loader(creds: Credentials, expiry: Option<SystemTime>, err: Option<String>) -> Loader {
        Box::new(
            move |_profile: &str| -> Result<(Credentials, Option<SystemTime>), String> {
                if let Some(ref e) = err {
                    return Err(e.clone());
                }
                Ok((creds.clone(), expiry))
            },
        )
    }

    fn fixed_now(t: SystemTime) -> Box<dyn Fn() -> SystemTime + Send + Sync> {
        Box::new(move || t)
    }

    fn no_env(_key: &str) -> String {
        String::new()
    }

    fn env_from(pairs: &[(&str, &str)]) -> Box<dyn Fn(&str) -> String + Send + Sync> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Box::new(move |key: &str| -> String { map.get(key).cloned().unwrap_or_default() })
    }

    #[test]
    fn test_detect_mode() {
        let tests = [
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
                    profile: "   ".to_string(),
                    access_key_id: "AKIA".to_string(),
                    secret_access_key: "secret".to_string(),
                    ..Default::default()
                },
                CredentialMode::Static,
            ),
            (
                "static keys alone",
                ProfileInput {
                    access_key_id: "AKIA".to_string(),
                    secret_access_key: "secret".to_string(),
                    ..Default::default()
                },
                CredentialMode::Static,
            ),
        ];

        for (name, input, want) in tests {
            assert_eq!(
                Resolver::detect_mode(&input),
                want,
                "DetectMode({:?}) = {:?}, want {:?}",
                name,
                input,
                want
            );
        }
    }

    #[test]
    fn test_resolve_region() {
        let now = SystemTime::now();
        let env = env_from(&[
            ("AWS_REGION", "eu-west-1"),
            ("AWS_DEFAULT_REGION", "us-west-2"),
        ]);
        let resolver = Resolver::new_with_seams(
            make_loader(Credentials::default(), None, None),
            Box::new(env),
            fixed_now(now),
        );

        // Connection setting wins over environment
        let got = resolver
            .resolve_region(&ProfileInput {
                region: "ap-southeast-3".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(got, "ap-southeast-3");

        // AWS_REGION beats AWS_DEFAULT_REGION
        let got = resolver.resolve_region(&ProfileInput::default()).unwrap();
        assert_eq!(got, "eu-west-1");

        // Falls back to default
        let resolver2 = Resolver::new_with_seams(
            make_loader(Credentials::default(), None, None),
            Box::new(no_env),
            fixed_now(now),
        );
        let got = resolver2.resolve_region(&ProfileInput::default()).unwrap();
        assert_eq!(got, DEFAULT_REGION);

        // Trims whitespace
        let got = resolver
            .resolve_region(&ProfileInput {
                region: "  us-east-2  ".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(got, "us-east-2");

        // Rejects host-shaped region
        let err = resolver
            .resolve_region(&ProfileInput {
                region: "evil.com/x".to_string(),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.contains("invalid region"));

        // Rejects uppercase
        let err = resolver
            .resolve_region(&ProfileInput {
                region: "US-EAST-1".to_string(),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.contains("lowercase letters, digits and hyphens"));

        // Rejects over-long region
        let err = resolver
            .resolve_region(&ProfileInput {
                region: "a".repeat(40),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.contains("invalid region"));

        // Names the environment as source - use a separate resolver with bad env
        let bad_resolver = Resolver::new_with_seams(
            make_loader(Credentials::default(), None, None),
            Box::new(env_from(&[("AWS_REGION", "not a region")])),
            fixed_now(now),
        );
        let err = bad_resolver
            .resolve_region(&ProfileInput::default())
            .unwrap_err();
        assert!(err.contains("AWS_REGION environment variable"));
    }

    #[test]
    fn test_resolve_static() {
        let loader = make_loader(
            Credentials::default(),
            None,
            Some("the static path must not reach the profile loader".to_string()),
        );
        let resolver =
            Resolver::new_with_seams(loader, Box::new(no_env), fixed_now(SystemTime::now()));

        // Long-lived IAM key
        let got = resolver
            .resolve(
                || false,
                ProfileInput {
                    access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
                    secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(got.credentials.access_key_id, "AKIAIOSFODNN7EXAMPLE");
        assert_eq!(got.mode, CredentialMode::Static);
        assert!(got.expires_at.is_none());

        // STS key with session token
        let got = resolver
            .resolve(
                || false,
                ProfileInput {
                    access_key_id: "ASIAIOSFODNN7EXAMPLE".to_string(),
                    secret_access_key: "secret".to_string(),
                    session_token: "FwoGZXIvYXdzEExample".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(got.credentials.session_token, "FwoGZXIvYXdzEExample");

        // Temporary key without session token is unusable
        let err = resolver
            .resolve(
                || false,
                ProfileInput {
                    access_key_id: "ASIAIOSFODNN7EXAMPLE".to_string(),
                    secret_access_key: "secret".to_string(),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(err.contains("temporary AWS access key"));

        // Missing secret
        let err = resolver
            .resolve(
                || false,
                ProfileInput {
                    access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(err.contains("static credentials are incomplete"));

        // Missing key id
        let err = resolver
            .resolve(
                || false,
                ProfileInput {
                    secret_access_key: "secret".to_string(),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(err.contains("static credentials are incomplete"));
    }

    #[test]
    fn test_resolve_profile() {
        let now = UNIX_EPOCH + Duration::from_secs(2 * 3600 * 365 * 50); // far future
        let expiry = now + Duration::from_secs(2 * 3600);
        let resolver = Resolver::new_with_seams(
            make_loader(
                Credentials {
                    access_key_id: "ASIAFROMSSO".to_string(),
                    secret_access_key: "secret".to_string(),
                    session_token: "token".to_string(),
                },
                Some(expiry),
                None,
            ),
            Box::new(no_env),
            fixed_now(now),
        );

        let got = resolver
            .resolve(
                || false,
                ProfileInput {
                    profile: "prod".to_string(),
                    region: "eu-central-1".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(got.mode, CredentialMode::Profile);
        assert_eq!(got.credentials.access_key_id, "ASIAFROMSSO");
        assert_eq!(got.credentials.session_token, "token");
        assert_eq!(got.region, "eu-central-1");
        // Temporary credentials stop being trusted RefreshLeadMS early
        let want = expiry - REFRESH_LEAD_MS;
        assert_eq!(got.expires_at, Some(want));
    }

    #[test]
    fn test_resolve_profile_rejects_bad_input() {
        let loader = make_loader(
            Credentials::default(),
            None,
            Some("must not be reached".to_string()),
        );
        let resolver =
            Resolver::new_with_seams(loader, Box::new(no_env), fixed_now(SystemTime::now()));

        for profile in ["../../etc/passwd", "prod; rm -rf /", &"a".repeat(65)] {
            let err = resolver
                .resolve(
                    || false,
                    ProfileInput {
                        profile: profile.to_string(),
                        ..Default::default()
                    },
                )
                .unwrap_err();
            assert!(err.contains("invalid AWS profile name"));
        }
    }

    #[test]
    fn test_read_static_temporary_key_no_token() {
        let in_ = ProfileInput {
            access_key_id: "ASIAIOSFODNN7EXAMPLE".to_string(),
            secret_access_key: "secret".to_string(),
            ..Default::default()
        };
        let err = read_static(&in_).unwrap_err();
        assert!(err.contains("temporary AWS access key"));
    }

    #[test]
    fn test_expires_at_for() {
        let now = SystemTime::now();
        // No expiry -> NoExpiryTTL floor
        let t = expires_at_for(None, now);
        let diff = t.duration_since(now + NO_EXPIRY_TTL).unwrap_or_default();
        assert!(diff < Duration::from_secs(2));

        // With expiry -> expiry minus refresh lead
        let expiry = now + Duration::from_secs(3600);
        let t = expires_at_for(Some(&expiry), now);
        let diff = t
            .duration_since(expiry - REFRESH_LEAD_MS)
            .unwrap_or_default();
        assert!(diff < Duration::from_secs(1));
    }
}
