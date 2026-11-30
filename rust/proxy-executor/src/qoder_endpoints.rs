//! The Rust port of `internal/proxy/executor/qoder_endpoints.go`.
//! Qoder regional endpoints — port of open-sse/shared/qoder/constants.js
//! (QODER_REGION_BASES, qoderRegionOf, qoderInferenceBase, qoderJobTokenExchangeUrl,
//! qoderUserInfoUrl, qoderModelListUrl, QODER_CHAT_SIG_PATH).
//!
//! Qoder and Qoder CN are separate deployments with separate credentials, so
//! each keeps its own set and neither is ever routed to the other
//! (AGENTS.md section 3.A). These live in the executor package rather than the
//! dashboard because chat needs them too: model_config comes from the same
//! COSY-signed model list the dashboard reads.

/// QoderRegion is the deployment a request belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QoderRegion {
    Intl,
    Cn,
}

const QODER_JOB_TOKEN_PREFIX: &str = "jt-";

/// QoderChatSigPath is the COSY-signed inference path, relative to /algo.
pub const QODER_CHAT_SIG_PATH: &str = "/api/v2/service/pro/sse/agent_chat_generation";

/// QoderImageUploadSigPath is the COSY-signed image upload path, relative to
/// /algo. Port of upstream QODER_IMAGE_UPLOAD_SIG_PATH.
pub const QODER_IMAGE_UPLOAD_SIG_PATH: &str = "/api/v2/image/upload";

/// QoderEndpoints holds the hosts one Qoder deployment serves.
#[derive(Debug, Clone)]
pub struct QoderEndpoints {
    pub job_token_exchange_url: String,
    pub user_info_url: String,
    pub model_list_url: String,
    // ModelListURLAlt serves job-token traffic. Empty for CN, which has no
    // api2-style split — its single gateway serves every token kind.
    pub model_list_url_alt: String,
}

/// QoderRegionOf maps a provider id to its deployment. Anything that is not
/// qoder-cn is intl.
pub fn qoder_region_of(provider_id: &str) -> QoderRegion {
    if provider_id == "qoder-cn" {
        QoderRegion::Cn
    } else {
        QoderRegion::Intl
    }
}

/// QoderEndpointsFor returns the endpoint set for one provider id.
pub fn qoder_endpoints_for(provider_id: &str) -> QoderEndpoints {
    if qoder_region_of(provider_id) == QoderRegion::Cn {
        QoderEndpoints {
            job_token_exchange_url: "https://openapi.qoder.com.cn/api/v1/jobToken/exchange"
                .to_string(),
            user_info_url: "https://openapi.qoder.com.cn/api/v1/userinfo".to_string(),
            model_list_url: "https://gateway.qoder.com.cn/algo/api/v2/model/list".to_string(),
            model_list_url_alt: String::new(),
        }
    } else {
        QoderEndpoints {
            job_token_exchange_url: "https://openapi.qoder.sh/api/v1/jobToken/exchange".to_string(),
            user_info_url: "https://openapi.qoder.sh/api/v1/userinfo".to_string(),
            model_list_url: "https://api3.qoder.sh/algo/api/v2/model/list".to_string(),
            model_list_url_alt: "https://api2.qoder.sh/algo/api/v2/model/list".to_string(),
        }
    }
}

/// ModelListURLForToken picks the host that serves this credential's token kind.
/// A job token needs the alt host; everything else uses the primary.
impl QoderEndpoints {
    pub fn model_list_url_for_token(&self, token: &str) -> String {
        if token.starts_with(QODER_JOB_TOKEN_PREFIX) && !self.model_list_url_alt.is_empty() {
            self.model_list_url_alt.clone()
        } else {
            self.model_list_url.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_qoder_region_of_intl() {
        assert_eq!(qoder_region_of("qoder"), QoderRegion::Intl);
        assert_eq!(qoder_region_of("qoder-other"), QoderRegion::Intl);
        assert_eq!(qoder_region_of(""), QoderRegion::Intl);
    }

    #[test]
    fn test_qoder_region_of_cn() {
        assert_eq!(qoder_region_of("qoder-cn"), QoderRegion::Cn);
    }

    #[test]
    fn test_qoder_endpoints_for_intl() {
        let ep = qoder_endpoints_for("qoder");
        assert_eq!(
            ep.job_token_exchange_url,
            "https://openapi.qoder.sh/api/v1/jobToken/exchange"
        );
        assert_eq!(ep.user_info_url, "https://openapi.qoder.sh/api/v1/userinfo");
        assert_eq!(
            ep.model_list_url,
            "https://api3.qoder.sh/algo/api/v2/model/list"
        );
        assert_eq!(
            ep.model_list_url_alt,
            "https://api2.qoder.sh/algo/api/v2/model/list"
        );
    }

    #[test]
    fn test_qoder_endpoints_for_cn() {
        let ep = qoder_endpoints_for("qoder-cn");
        assert_eq!(
            ep.job_token_exchange_url,
            "https://openapi.qoder.com.cn/api/v1/jobToken/exchange"
        );
        assert_eq!(
            ep.user_info_url,
            "https://openapi.qoder.com.cn/api/v1/userinfo"
        );
        assert_eq!(
            ep.model_list_url,
            "https://gateway.qoder.com.cn/algo/api/v2/model/list"
        );
        assert_eq!(ep.model_list_url_alt, "");
    }

    #[test]
    fn test_model_list_url_for_token_job_token() {
        let ep = qoder_endpoints_for("qoder");
        let url = ep.model_list_url_for_token("jt-abc123");
        assert_eq!(url, "https://api2.qoder.sh/algo/api/v2/model/list");
    }

    #[test]
    fn test_model_list_url_for_token_device_token() {
        let ep = qoder_endpoints_for("qoder");
        let url = ep.model_list_url_for_token("dt-abc123");
        assert_eq!(url, "https://api3.qoder.sh/algo/api/v2/model/list");
    }

    #[test]
    fn test_model_list_url_for_token_cn() {
        let ep = qoder_endpoints_for("qoder-cn");
        let url = ep.model_list_url_for_token("jt-abc123");
        // CN has no alt, so always returns primary
        assert_eq!(url, "https://gateway.qoder.com.cn/algo/api/v2/model/list");
    }
}
