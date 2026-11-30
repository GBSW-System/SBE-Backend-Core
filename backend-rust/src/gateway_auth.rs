//! 업무 RPC에 붙는 Tonic 인터셉터. Java 게이트웨이의 서비스 자격 증명을 확인한 후 도메인 핸들러로 요청을 넘긴다.

use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tonic::{Request, Status, service::Interceptor};

/// Java 게이트웨이가 서비스 자격 증명을 전달하는 gRPC 메타데이터 키다.
const GATEWAY_HEADER: &str = "x-sbe-gateway-token";

/// 서버 시작 시 계산한 게이트웨이 토큰의 SHA-256 해시를 보관한다. 각 RPC에 복제되는 인터셉터는 요청마다 같은 기준으로 발신자를 확인한다.
#[derive(Clone)]
pub(crate) struct GatewayAuth {
    /// 설정한 토큰의 SHA-256 해시. 요청의 해시와 같은 32바이트 길이로 비교한다.
    token_hash: [u8; 32],
}

impl GatewayAuth {
    /// 환경 설정에서 읽은 토큰이 공백 없는 출력 가능한 ASCII인지 검사하고 비교용 해시를 만든다. 비어 있거나 사용할 수 없는 문자가 있으면 서버 시작 단계에서 오류를 반환한다.
    pub(crate) fn new(token: &str) -> Result<Self> {
        // 서버 시작 시 한 번 검증한다.
        ensure!(
            !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic()),
            "SBE_GATEWAY_TOKEN에는 공백 없는 ASCII 토큰을 설정하세요."
        );
        Ok(Self {
            token_hash: Sha256::digest(token.as_bytes()).into(),
        })
    }
}

impl Interceptor for GatewayAuth {
    /// 요청 메타데이터에 게이트웨이 헤더가 정확히 하나 있고 그 해시가 일치하면 요청을 그대로 반환한다. 누락·중복·불일치는 같은 인증 오류로 처리한다.
    fn call(&mut self, request: Request<()>) -> Result<Request<()>, Status> {
        // 같은 이름의 헤더가 여러 번 올 수도 있으므로 전부 가져온다.
        let values = request.metadata().get_all(GATEWAY_HEADER);
        let mut tokens = values.iter();

        // 첫 번째 값은 있고 두 번째 값은 없어야 한다. 즉 정확히 한 개다.
        if let (Some(token), None) = (tokens.next(), tokens.next()) {
            let received = Sha256::digest(token.as_encoded_bytes());

            // 고정 길이 해시를 상수 시간 비교 함수로 확인한다.
            if bool::from(self.token_hash.as_slice().ct_eq(received.as_slice())) {
                return Ok(request); // 실제 RPC 핸들러로 진행한다.
            }
        }

        // 누락, 중복, 불일치는 모두 같은 인증 오류로 응답한다.
        Err(Status::unauthenticated("게이트웨이 인증이 필요합니다."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonic::Code;

    /// 올바른 값 한 개만 허용하고, 값이 없거나 틀리거나 같은 헤더가 두 번 온 요청은 거절하는지 확인한다.
    #[test]
    fn requires_one_matching_gateway_token() {
        let mut auth = GatewayAuth::new("test-token").unwrap();

        // 각 입력에서 기대하는 오류 코드를 짝지어 같은 검사를 반복한다.
        // 마지막 행의 None은 "오류 없음"이다.
        for (headers, expected) in [
            (vec![], Some(Code::Unauthenticated)),
            (vec!["other"], Some(Code::Unauthenticated)),
            (vec!["test-token", "other"], Some(Code::Unauthenticated)),
            (vec!["test-token"], None),
        ] {
            let mut request = Request::new(());
            for value in headers {
                request
                    .metadata_mut()
                    .append(GATEWAY_HEADER, value.parse().unwrap());
            }
            assert_eq!(auth.call(request).err().map(|e| e.code()), expected);
        }
    }

    /// 빈 문자열, 공백, 줄바꿈, 비ASCII 문자를 포함하는 토큰으로는 인터셉터를 만들 수 없는지 확인한다.
    #[test]
    fn rejects_unusable_configured_tokens() {
        for token in ["", " ", "test\ntoken", "토큰"] {
            // 서버 설정 자체가 잘못된 경우도 검사한다.
            assert!(GatewayAuth::new(token).is_err());
        }
    }
}
