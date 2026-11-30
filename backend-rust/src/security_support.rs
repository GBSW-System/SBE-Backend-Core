use sha2::{Digest, Sha256};
use tonic::{Status, metadata::MetadataMap};

pub(crate) fn bearer_hash(metadata: &MetadataMap) -> Result<[u8; 32], Status> {
    let values = metadata.get_all("authorization");
    let mut values = values.iter();
    let token = values
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_graphic()));
    match (token, values.next()) {
        (Some(value), None) => Ok(Sha256::digest(value.as_bytes()).into()),
        _ => Err(Status::unauthenticated("유효한 세션 토큰이 필요합니다.")),
    }
}
