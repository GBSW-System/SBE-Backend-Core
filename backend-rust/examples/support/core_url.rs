use anyhow::{Result, ensure};
use url::{Host, Url};

/// Resolve a deployment origin or an already-prefixed gateway URL to a directory URL.
pub fn core_api_base(input: &str) -> Result<Url> {
    let mut base = Url::parse(input)?;
    let local = match base.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain("localhost")) => true,
        _ => false,
    };
    ensure!(
        (base.scheme() == "https" || (base.scheme() == "http" && local))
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
