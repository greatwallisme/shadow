//! reqwest projection of the workspace proxy decision (contract 234).
//!
//! The decision itself — URL parsing, credential resolution, `no_proxy`
//! matching, loopback defaults — lives in `shadow_protocol::proxy`. This
//! module only PROJECTS that decision onto a `reqwest::ClientBuilder`:
//! `shadow-core`'s web tools and the three adapters in this crate share it,
//! so no consumer re-derives proxy selection.
//!
//! Adding an explicit proxy also disables reqwest's automatic environment
//! detection (`auto_sys_proxy`). That is deliberate: the plan already folded
//! the environment in, and a second, independent read would let reqwest
//! disagree with the single-source decision (for example around `no_proxy`
//! and loopback handling).

use shadow_protocol::ProxyPlan;

/// Applies `plan` to `builder`. With no plan the builder is returned
/// untouched — except that reqwest's own environment detection is switched
/// OFF (`no_proxy()`), so the process decision stays the single source even
/// when the plan is "direct".
///
/// # Errors
///
/// Returns a named error when reqwest refuses a URL the protocol parser
/// accepted. Dropping the proxy instead would send credentialed traffic
/// direct and bypass the operator's egress policy, so the caller must treat
/// this as a configuration failure rather than a degraded mode.
pub fn apply(
    builder: reqwest::ClientBuilder,
    plan: Option<&ProxyPlan>,
) -> Result<reqwest::ClientBuilder, String> {
    let Some(plan) = plan else {
        // No configured proxy: direct, and never re-read the environment
        // behind the plan's back.
        return Ok(builder.no_proxy());
    };
    let exclusions = reqwest::NoProxy::from_string(&plan.reqwest_no_proxy());
    let mut builder = builder;
    if let Some(endpoint) = plan.endpoint_for(false) {
        let proxy = reqwest::Proxy::http(endpoint.url_with_credentials())
            .map_err(|error| format!("proxy {}: {error}", endpoint.redacted()))?;
        builder = builder.proxy(proxy.no_proxy(exclusions.clone()));
    }
    if let Some(endpoint) = plan.endpoint_for(true) {
        let proxy = reqwest::Proxy::https(endpoint.url_with_credentials())
            .map_err(|error| format!("proxy {}: {error}", endpoint.redacted()))?;
        builder = builder.proxy(proxy.no_proxy(exclusions));
    }
    Ok(builder)
}

#[cfg(test)]
mod tests {
    use super::apply;
    use shadow_protocol::ProxyPlan;

    fn plan(url: &str) -> ProxyPlan {
        ProxyPlan::build(Some(url), None, &|_| None)
            .expect("builds")
            .expect("configured")
    }

    #[test]
    fn test_apply_without_plan_builds() {
        apply(reqwest::Client::builder(), None)
            .expect("direct projection")
            .build()
            .expect("direct client builds");
    }

    #[test]
    fn test_apply_with_http_and_socks_plans_builds() {
        for url in [
            "http://proxy:8080",
            "http://user:pass@proxy:8080",
            "socks5h://127.0.0.1:1080",
            "socks5://user:pass@127.0.0.1:1080",
            "http://us%C3%A4r:p%C3%A4ss@proxy:8080",
        ] {
            apply(reqwest::Client::builder(), Some(&plan(url)))
                .unwrap_or_else(|error| panic!("{url}: {error}"))
                .build()
                .unwrap_or_else(|error| panic!("{url}: {error}"));
        }
    }
}
