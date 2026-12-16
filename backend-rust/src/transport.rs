//! gRPC 서버의 전송 설정. 인증서와 개인 키를 함께 제공한 경우 서버 측 TLS를 구성한다.

use anyhow::{Context, Result, bail};
use std::{env, fs, path::Path};
use tonic::transport::{Identity, Server, ServerTlsConfig};

/// 인증서와 개인 키 파일 경로를 환경 변수에서 읽어 사용할 Tonic 서버 빌더를 만든다.
pub(crate) fn server(addr: std::net::SocketAddr) -> Result<Server> {
    let certificate = env::var_os("SBE_GRPC_TLS_CERT_FILE");
    let private_key = env::var_os("SBE_GRPC_TLS_KEY_FILE");
    if certificate.is_none()
        && private_key.is_none()
        && !(addr.ip().is_loopback() && env::var("SBE_GRPC_TLS_ENABLED").as_deref() == Ok("false"))
    {
        bail!(
            "gRPC TLS 인증서와 키를 설정하세요. 로컬 개발에서만 명시적으로 평문을 사용할 수 있습니다."
        );
    }
    configure(
        certificate.as_deref().map(Path::new),
        private_key.as_deref().map(Path::new),
    )
}

/// 두 경로가 모두 없으면 기본 서버를 반환하고, 둘 다 있으면 PEM 파일을 읽어 TLS를 구성한다. 한쪽만 지정하거나 파일을 사용할 수 없으면 시작 오류를 반환한다.
fn configure(certificate: Option<&Path>, private_key: Option<&Path>) -> Result<Server> {
    // 인증서와 키 중 하나만 빠져도 설정 오류다. 이때 평문으로 서버를 열지 않는다.
    let builder = Server::builder();
    match (certificate, private_key) {
        // 루프백의 로컬 개발이나 TLS를 종료하는 프록시 뒤에서 사용한다.
        (None, None) => Ok(builder),
        (Some(cert), Some(key)) => {
            let certificate = fs::read(cert).context("gRPC TLS 인증서 파일 읽기 실패")?;
            let private_key = fs::read(key).context("gRPC TLS 개인 키 파일 읽기 실패")?;
            // 의존성에서 ring과 aws-lc-rs가 함께 활성화된다. Tonic은 프로세스 제공자를 사용한다.
            if rustls::crypto::CryptoProvider::get_default().is_none() {
                let _ = rustls::crypto::ring::default_provider().install_default();
            }
            let tls = ServerTlsConfig::new().identity(Identity::from_pem(certificate, private_key));
            builder
                .tls_config(tls)
                .context("gRPC TLS 인증서 또는 개인 키가 유효하지 않습니다.")
        }
        _ => bail!("SBE_GRPC_TLS_CERT_FILE과 SBE_GRPC_TLS_KEY_FILE을 함께 설정하세요."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TLS를 생략한 설정은 성공하고, 자격 증명의 짝이 맞지 않거나 파일이 없거나 PEM이 잘못되면 실패하는지 확인한다.
    #[test]
    fn optional_tls_rejects_partial_or_unreadable_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.pem");
        let invalid = dir.path().join("invalid.pem");
        fs::write(&invalid, b"not a PEM file").unwrap();
        assert!(configure(None, None).is_ok());
        assert!(configure(Some(&invalid), None).is_err());
        assert!(configure(None, Some(&invalid)).is_err());
        assert!(configure(Some(&missing), Some(&invalid)).is_err());
        assert!(configure(Some(&invalid), Some(&missing)).is_err());
        assert!(configure(Some(&invalid), Some(&invalid)).is_err());
    }
}
