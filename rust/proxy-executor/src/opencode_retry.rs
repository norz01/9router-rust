//! The Rust port of `internal/proxy/executor/opencode_retry.go`.
//! OpenCode free-tier refusal retry logic.
//!
//! The OpenCode free-tier gate occasionally refuses a request whose fingerprint
//! is correct, and the same request succeeds when repeated. That makes one
//! retry worth paying for: it recovers the blip without the latency cost of a
//! longer cycle.
//!
//! Deliberately one retry, not a loop. While the gate is refusing on identity
//! (see #367, where every client variant was refused) no number of attempts
//! succeeds, so each extra attempt only delays the router's advance to a
//! fallback connection and the caller's actionable status. A single repeat
//! costs at most open_code_retry_delay and still catches the transient case.

use crate::opencode_retry_cooldown::{note_open_code_retry_refused, open_code_retry_cooling_down};
use constants_rs::UpstreamErrLimit;
use http::{HeaderMap, StatusCode};
use proxy_http::error::UpstreamError;
use std::time::{Duration, SystemTime};

/// open_code_retry_delay is the wait before the single retry. Short enough that
/// someone waiting on a completion does not notice it, long enough that the
/// repeat is not issued into the same instant as the refusal.
pub const OPEN_CODE_RETRY_DELAY: Duration = Duration::from_millis(200);

/// open_code_refusal_token is the error type the gate puts in the body. Matched
/// as a token rather than the prose, because the message has already been
/// reworded once ("...Download it at https://opencode.ai and keep building.").
pub const OPEN_CODE_REFUSAL_TOKEN: &str = "FreeTierError";

/// is_open_code_refusal reports whether a failure is the gate refusing this
/// request, as opposed to a genuine account, quota or auth error. Only this
/// refusal is retried: a 403 meaning "insufficient credit" fails identically
/// forever, and repeating it would burn quota and delay the error the caller
/// needs to see.
pub fn is_open_code_refusal(ue: &UpstreamError) -> bool {
    if ue.status_code() != StatusCode::FORBIDDEN.as_u16() {
        return false;
    }
    ue.body()
        .windows(OPEN_CODE_REFUSAL_TOKEN.len())
        .any(|w| w == OPEN_CODE_REFUSAL_TOKEN.as_bytes())
}

/// open_code_abuse_phrases are the wordings upstream uses when the refusal is a
/// network-level flag on this egress rather than a request-shape verdict.
///
/// The list is deliberately narrow. The gate answers ONE 403 FreeTierError body
/// for at least five unrelated causes — a refused egress, an abuse-flagged
/// egress, tool declarations that are not the CLI built-ins, a User-Agent that
/// is not the CLI shape, and a missing session header — and ours cannot tell
/// them apart beyond this token. Only the abuse flag is made worse by a retry:
/// no header, session or body change clears it, so replaying the request only
/// extends the penalty. The other four fail identically on a replay anyway, so
/// they stay on the single-retry path where a transient case still recovers.
pub const OPEN_CODE_ABUSE_PHRASES: &[&str] = &[
    "detected abusive traffic",
    "abuse traffic",
    "abuse of traffic",
];

/// is_open_code_terminal_refusal reports whether a gate refusal is the egress-level
/// abuse flag, which no client-side change can clear.
pub fn is_open_code_terminal_refusal(ue: &UpstreamError) -> bool {
    if !is_open_code_refusal(ue) {
        return false;
    }
    let body = ue.body();
    OPEN_CODE_ABUSE_PHRASES
        .iter()
        .any(|phrase| contains_fold_ascii(body, phrase.as_bytes()))
}

/// contains_fold_ascii reports whether b contains s, comparing ASCII
/// case-insensitively.
///
/// It exists instead of bytes.ToLower because the refusal body is capped at
/// constants.UpstreamErrLimit (1 MiB): lowercasing that much on every refusal
/// allocates a megabyte on the 1 vCPU box this gateway is sized for (AGENTS.md
/// §4.A/§4.G). This scan allocates nothing.
pub fn contains_fold_ascii(b: &[u8], s: &[u8]) -> bool {
    if s.is_empty() {
        return true;
    }
    if s.len() > b.len() {
        return false;
    }
    for i in 0..=(b.len() - s.len()) {
        if matches_fold_ascii(&b[i..], s) {
            return true;
        }
    }
    false
}

/// matches_fold_ascii compares the first len(s) bytes of b against s.
fn matches_fold_ascii(b: &[u8], s: &[u8]) -> bool {
    b.iter()
        .zip(s.iter())
        .all(|(a, c)| lower_ascii(*a) == lower_ascii(*c))
}

/// lower_ascii folds one ASCII byte to lower case; every other byte is returned
/// unchanged, so multi-byte UTF-8 is compared byte-for-byte.
fn lower_ascii(c: u8) -> u8 {
    if c.is_ascii_uppercase() {
        return c + (b'a' - b'A');
    }
    c
}

/// open_code_usage_limit_token is the error type the gate answers with when the
/// budget accounted to the upstream session is spent. Matched as a token for the
/// same reason as the refusal above: the prose is not stable.
pub const OPEN_CODE_USAGE_LIMIT_TOKEN: &str = "FreeUsageLimitError";

/// is_opencode_usage_limit reports whether the gate answered 429 because the
/// budget of the upstream session the request traveled on is spent — as opposed
/// to a per-egress or per-key rate limit, which no session change cures.
pub fn is_opencode_usage_limit(ue: &UpstreamError) -> bool {
    ue.status_code() == StatusCode::TOO_MANY_REQUESTS.as_u16()
        && ue
            .body()
            .windows(OPEN_CODE_USAGE_LIMIT_TOKEN.len())
            .any(|w| w == OPEN_CODE_USAGE_LIMIT_TOKEN.as_bytes())
}

/// refused_response_to_error moves a gate answer (403/429) from the response
/// position into the error position. The stealth forward and ForwardOpenAI both
/// return a non-200 as a plain response, while the refusal classifiers read the
/// error position — without this lift a 403 FreeTierError or a 429
/// FreeUsageLimitError would sail past every retry untouched. The body is read
/// here (capped) because the token lives in it; the response is consumed.
///
/// The response headers travel with the error because Retry-After lives only
/// there: a spent free-tier allowance announces its reset in that header, and
/// dropping it left the caller waiting the hardcoded minute instead of the real
/// window. The plain-HTTP path (proxy.do_request_once) already keeps this header,
/// so carrying it here stops the two transports from disagreeing.
pub fn refused_response_to_error(
    status_code: u16,
    body: &[u8],
    headers: &HeaderMap,
) -> Option<UpstreamError> {
    if status_code != StatusCode::FORBIDDEN.as_u16()
        && status_code != StatusCode::TOO_MANY_REQUESTS.as_u16()
    {
        return None;
    }
    let limited: Vec<u8> = body[..body.len().min(UpstreamErrLimit)].to_vec();
    Some(UpstreamError::new(
        status_code,
        limited,
        headers.clone(),
        None,
    ))
}

/// forward_open_code issues the request and returns the settled result: the
/// response to stream from, or the error to report. It performs the single
/// retry described above and nothing more.
///
/// The repeat goes out over send_direct, a DIRECT egress, not over the egress
/// that just failed: the refusal is the gate declining this address, so a replay
/// through the same proxy repeats the refusal.
///
/// `strict_proxy` reports whether the caller forbade routing around its proxy.
pub fn forward_open_code(
    strict_proxy: bool,
    send: &mut impl FnMut() -> Result<
        (u16, Vec<u8>, HeaderMap),
        Box<dyn std::error::Error + Send + Sync + 'static>,
    >,
    send_direct: &mut impl FnMut() -> Result<
        (u16, Vec<u8>, HeaderMap),
        Box<dyn std::error::Error + Send + Sync + 'static>,
    >,
) -> Result<(u16, Vec<u8>, HeaderMap), Box<dyn std::error::Error + Send + Sync + 'static>> {
    match send() {
        Ok((status_code, body, headers)) => {
            if let Some(ue) = refused_response_to_error(status_code, &body, &headers) {
                // The response is consumed; the refusal now lives in err.
                let err: Box<dyn std::error::Error + Send + Sync + 'static> = Box::new(ue);
                return handle_refusal(strict_proxy, err, send_direct);
            }
            Ok((status_code, body, headers))
        }
        Err(err) => {
            let ue = err.downcast_ref::<UpstreamError>();
            if ue.is_none() || !is_open_code_refusal(ue.unwrap()) {
                return Err(err);
            }
            let ue = ue.unwrap().clone();
            handle_refusal(strict_proxy, Box::new(ue), send_direct)
        }
    }
}

/// handle_refusal applies the refusal classification logic: terminal refusal,
/// strict-proxy check, cooldown check, then single retry over send_direct.
fn handle_refusal(
    strict_proxy: bool,
    err: Box<dyn std::error::Error + Send + Sync + 'static>,
    send_direct: &mut impl FnMut() -> Result<
        (u16, Vec<u8>, HeaderMap),
        Box<dyn std::error::Error + Send + Sync + 'static>,
    >,
) -> Result<(u16, Vec<u8>, HeaderMap), Box<dyn std::error::Error + Send + Sync + 'static>> {
    let ue = err.downcast_ref::<UpstreamError>().unwrap();

    // The egress-level abuse flag is terminal: no header, session or body change
    // clears it, so a replay only extends the penalty. Answer with the refusal
    // itself, before the strict-proxy check and before the retry sleep — this is
    // a property of the refusal, not of the caller's egress policy.
    if is_open_code_terminal_refusal(ue) {
        return Err(Box::new(ue.clone()));
    }
    // The caller forbade routing around its proxy; report the refusal instead.
    if strict_proxy {
        return Err(Box::new(ue.clone()));
    }
    // A replay that was itself refused says this egress is out, not that the
    // request shape was stale. Replaying again within the cooldown cannot
    // succeed; skip it (and its sleep) rather than amplify the penalty. Placed
    // after the strict-proxy check because that path never replays at all.
    if open_code_retry_cooling_down(SystemTime::now()) {
        return Err(Box::new(ue.clone()));
    }

    std::thread::sleep(OPEN_CODE_RETRY_DELAY);

    match send_direct() {
        Ok((status_code, body, headers)) => {
            if let Some(replay_ue) = refused_response_to_error(status_code, &body, &headers) {
                // The replay was refused as well; the original refusal is the answer.
                note_open_code_retry_refused(SystemTime::now());
                return Err(Box::new(replay_ue));
            }
            Ok((status_code, body, headers))
        }
        Err(direct_err) => {
            // The replay failed too. The gate's refusal is the actionable answer, so
            // report it rather than the replay's follow-on error.
            note_refused_replay(&*direct_err);
            Err(err)
        }
    }
}

/// note_refused_replay arms the cooldown when a replay came back refused.
///
/// It reads both positions a refusal can arrive in: send_direct is
/// proxy.ForwardOpenAI on the plain lanes, which converts a non-200 into an
/// error, while the stealth forward returns it as a plain response. Recording
/// only the response position would leave the common lane without a cooldown at
/// all.
pub fn note_refused_replay(err: &(dyn std::error::Error + Send + Sync + 'static)) {
    if let Some(ue) = err.downcast_ref::<UpstreamError>() {
        if is_open_code_refusal(ue) {
            note_open_code_retry_refused(SystemTime::now());
        }
    }
}

/// forward_open_code_rotating extends the free-lane forward with one session
/// rotation. The free tier accounts its quota per upstream session, and the
/// official CLI recovers a spent session the same way it starts every
/// conversation: with a freshly minted session id and a fresh budget. When the
/// gate answers 429 FreeUsageLimitError on a router-minted stable session, the
/// same recovery applies — rotate() installs a new session on the request and
/// the replay goes out once on it. A client-supplied session travels as rotate
/// == None: it identifies the caller's own conversation upstream and is never
/// swapped behind its back.
///
/// Deliberately one rotation, like the refusal retry above: if the fresh
/// session also answers 429, the limit is not the session's (an egress-wide
/// budget or a genuine rate limit) and the caller's fallback machinery owns
/// the advance.
pub fn forward_open_code_rotating(
    strict_proxy: bool,
    mut send: impl FnMut() -> Result<
        (u16, Vec<u8>, HeaderMap),
        Box<dyn std::error::Error + Send + Sync + 'static>,
    >,
    mut send_direct: impl FnMut() -> Result<
        (u16, Vec<u8>, HeaderMap),
        Box<dyn std::error::Error + Send + Sync + 'static>,
    >,
    rotate: Option<impl FnOnce()>,
) -> Result<(u16, Vec<u8>, HeaderMap), Box<dyn std::error::Error + Send + Sync + 'static>> {
    match forward_open_code(strict_proxy, &mut send, &mut send_direct) {
        Ok(r) => Ok(r),
        Err(err) => {
            let rotate = rotate;
            if rotate.is_none() {
                return Err(err);
            }
            let ue = err.downcast_ref::<UpstreamError>();
            if ue.is_none() || !is_opencode_usage_limit(ue.unwrap()) {
                return Err(err);
            }
            // log.Warn("opencode", "free session budget spent, rotating session and replaying once")
            rotate.unwrap()();
            forward_open_code(strict_proxy, &mut send, &mut send_direct)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderMap;

    #[test]
    fn test_is_open_code_refusal_true() {
        let ue = UpstreamError::new(
            StatusCode::FORBIDDEN.as_u16(),
            b"FreeTierError: refused".to_vec(),
            HeaderMap::new(),
            None,
        );
        assert!(is_open_code_refusal(&ue));
    }

    #[test]
    fn test_is_open_code_refusal_wrong_status() {
        let ue = UpstreamError::new(
            StatusCode::OK.as_u16(),
            b"FreeTierError".to_vec(),
            HeaderMap::new(),
            None,
        );
        assert!(!is_open_code_refusal(&ue));
    }

    #[test]
    fn test_is_open_code_refusal_no_token() {
        let ue = UpstreamError::new(
            StatusCode::FORBIDDEN.as_u16(),
            b"some other error".to_vec(),
            HeaderMap::new(),
            None,
        );
        assert!(!is_open_code_refusal(&ue));
    }

    #[test]
    fn test_is_open_code_terminal_refusal_abuse() {
        let ue = UpstreamError::new(
            StatusCode::FORBIDDEN.as_u16(),
            b"FreeTierError: detected abusive traffic".to_vec(),
            HeaderMap::new(),
            None,
        );
        assert!(is_open_code_terminal_refusal(&ue));
    }

    #[test]
    fn test_is_open_code_terminal_refusal_not_abuse() {
        let ue = UpstreamError::new(
            StatusCode::FORBIDDEN.as_u16(),
            b"FreeTierError: something else".to_vec(),
            HeaderMap::new(),
            None,
        );
        assert!(!is_open_code_terminal_refusal(&ue));
    }

    #[test]
    fn test_is_opencode_usage_limit_true() {
        let ue = UpstreamError::new(
            StatusCode::TOO_MANY_REQUESTS.as_u16(),
            b"FreeUsageLimitError".to_vec(),
            HeaderMap::new(),
            None,
        );
        assert!(is_opencode_usage_limit(&ue));
    }

    #[test]
    fn test_is_opencode_usage_limit_wrong_status() {
        let ue = UpstreamError::new(
            StatusCode::FORBIDDEN.as_u16(),
            b"FreeUsageLimitError".to_vec(),
            HeaderMap::new(),
            None,
        );
        assert!(!is_opencode_usage_limit(&ue));
    }

    #[test]
    fn test_contains_fold_ascii() {
        assert!(contains_fold_ascii(b"Hello World", b"world"));
        assert!(contains_fold_ascii(b"Hello World", b"HELLO"));
        assert!(!contains_fold_ascii(b"Hello World", b"goodbye"));
        assert!(contains_fold_ascii(b"abc", b""));
    }

    #[test]
    fn test_lower_ascii() {
        assert_eq!(lower_ascii(b'A'), b'a');
        assert_eq!(lower_ascii(b'Z'), b'z');
        assert_eq!(lower_ascii(b'a'), b'a');
        assert_eq!(lower_ascii(b'5'), b'5');
    }

    #[test]
    fn test_refused_response_to_error_non_refusal_status() {
        let result = refused_response_to_error(StatusCode::OK.as_u16(), b"ok", &HeaderMap::new());
        assert!(result.is_none());
    }

    #[test]
    fn test_refused_response_to_error_forbidden() {
        let result = refused_response_to_error(
            StatusCode::FORBIDDEN.as_u16(),
            b"FreeTierError",
            &HeaderMap::new(),
        );
        assert!(result.is_some());
        let ue = result.unwrap();
        assert_eq!(ue.status_code(), StatusCode::FORBIDDEN.as_u16());
    }
}
