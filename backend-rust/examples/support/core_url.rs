//! 예제 서비스가 원격 코어 또는 로컬 게이트웨이의 API 주소를 일관되게 구성하도록 돕는다.

use anyhow::{Result, ensure};
use url::{Host, Url};

/// 코어 주소의 프록시 경로를 보존하고 `/api/sbe/`로 끝나는 기본 URL을 반환한다.
/// 루프백을 제외하면 HTTPS를 요구하며 사용자 정보나 쿼리가 섞인 주소를 거부한다.
pub fn core_api_base(input: &str) -> Result<Url> {
    core_api_base_with_policy(
        input,
        std::env::var("SBE_ALLOW_LOOPBACK_HTTP").as_deref() == Ok("true"),
    )
}

pub fn core_api_base_with_policy(input: &str, allow_loopback_http: bool) -> Result<Url> {
    let mut base = Url::parse(input)?;
    let local = match base.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    ensure!(
        (base.scheme() == "https" || (base.scheme() == "http" && local && allow_loopback_http))
            && base.host().is_some()
            && base.username().is_empty()
            && base.password().is_none()
            && base.query().is_none()
            && base.fragment().is_none(),
        "코어 주소는 HTTPS 또는 로컬 HTTP 주소여야 합니다."
    );
    let path = base.path().trim_end_matches('/');
    let prefix = if path.ends_with("/api/sbe") {
        format!("{path}/")
    } else {
        format!("{path}/api/sbe/")
    };
    base.set_path(&prefix);
    Ok(base)
}

#[cfg(test)]
mod tls_policy_tests {
    use super::*;
    #[test]
    fn credentials_require_https_unless_numeric_loopback_is_explicitly_enabled() {
        assert!(core_api_base_with_policy("https://school.test", false).is_ok());
        assert!(core_api_base_with_policy("http://127.0.0.1", false).is_err());
        assert!(core_api_base_with_policy("http://127.0.0.1", true).is_ok());
        assert!(core_api_base_with_policy("http://school.test", true).is_err());
    }
}
