# 코어에 서브 백엔드 연결하기

코어 HTTP 포트(기본 8080), 코어 gRPC 포트(기본 50051), DB 포트와 다른 포트를 서비스에 지정합니다. 현재 활성 서비스의 포트는 [포트 조회](bashCollection.md#check-using-ports)로 확인합니다.

## 서비스 등록

`core.services.manage` 권한이 있는 계정으로 코어에 로그인하고 `accessToken`을 받습니다. 다음 명령은 zsh에서 실행합니다.

```zsh
CORE_URL=http://127.0.0.1:8080/api/sbe
SERVICE_CODE=sample
SERVICE_NAME="샘플 서비스"
read -rs 'ADMIN_TOKEN?관리자 accessToken: '; echo
curl -sS -i "$CORE_URL/admin/services" \
  -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN") \
  --json "$(jq -n --arg code "$SERVICE_CODE" --arg name "$SERVICE_NAME" '{code:$code,name:$name}')"

read -r 'SERVICE_ID?등록 응답의 id: '
read -r 'REVISION?등록 응답의 revision: '
curl -sS -i -X PUT "$CORE_URL/admin/services/$SERVICE_ID/status" \
  -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN") \
  --json "$(jq -n --argjson r "$REVISION" '{expectedRevision:$r,active:true}')"
```

이미 활성화한 서비스는 ID와 기존 서비스 계정을 재사용할 수 있습니다. 새 계정이 필요하면 `POST /admin/services/{serviceId}/accounts`에 계정명과 필요한 `scopes`를 보냅니다. 자동 포트 보고에는 `ports.report`를 추가합니다. 서비스별 추가 scope는 해당 프로젝트 문서에서 확인합니다. [서비스 계정 API](CoreAPI.md#registration)

## 서비스 설정과 연결 확인

발급된 토큰은 서브 백엔드의 `SBE_SERVICE_TOKEN`에 저장합니다. 같은 환경에 `SBE_SERVICE_ID`, `SBE_API_URL`과 서비스 포트를 설정합니다. 원격 코어는 HTTPS 주소를 사용합니다. 로컬에서 HTTP를 사용할 때는 숫자 루프백 주소와 `SBE_ALLOW_LOOPBACK_HTTP=true`를 지정합니다.

서비스의 실행 방법에 따라 시작한 뒤 [포트 조회](bashCollection.md#check-using-ports)에서 서비스 코드와 포트가 보고되는지 확인합니다. OpenAPI 명세를 코어 운영자 화면에 표시하려면 운영 설정에 서비스의 문서 출처를 등록합니다. [공통 Starter](CoreAPI.md#java), [API 문서 출처 등록](CoreAPI.md#operations)
