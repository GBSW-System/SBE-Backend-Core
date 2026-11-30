use anyhow::{Context, Result, bail};
use std::{env, fs, path::Path};
use tonic::transport::{Identity, Server, ServerTlsConfig};

pub(crate) fn server() -> Result<Server> {
    let certificate = env::var_os("SBE_GRPC_TLS_CERT_FILE");
    let private_key = env::var_os("SBE_GRPC_TLS_KEY_FILE");
    configure(
        certificate.as_deref().map(Path::new),
        private_key.as_deref().map(Path::new),
    )
}

fn configure(certificate: Option<&Path>, private_key: Option<&Path>) -> Result<Server> {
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
