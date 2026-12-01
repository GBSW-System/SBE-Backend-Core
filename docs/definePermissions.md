# 권한 추가법

`core.access.manage` 권한이 있는 관리자 토큰을 준비합니다. 같은 터미널에서 실행하세요.

```zsh
read -r 'CORE_URL?코어 URL (예: http://127.0.0.1:8080/api/sbe): '
read -rs 'ADMIN_TOKEN?관리자 accessToken: '; echo
```

## 1. 서비스 권한 등록

[서비스 권한 목록](bashCollection.md#checking-using-permissions)에 이미 있으면 숫자 `id`를 확인하고 2단계로 이동하세요. 새 권한은 [등록한 서비스 ID](HowToContain.md)와 기능 코드로 만듭니다. 예를 들어 서비스 `12`의 `meals.publish`는 `service.12.meals.publish`가 됩니다.

```zsh
read -r 'PROJECT_ID?서비스 ID: '
read -r 'SUFFIX?기능 코드 (영문 소문자·숫자·점·밑줄·하이픈): '
read -r 'PERMISSION_NAME?권한 표시 이름 (예: 식단 게시): '

curl -fsS -X POST "${CORE_URL%/}/admin/permissions" \
  -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN") \
  --json "$(jq -n --argjson serviceId "$PROJECT_ID" --arg code "service.$PROJECT_ID.$SUFFIX" \
    --arg name "$PERMISSION_NAME" '{serviceId: $serviceId, code: $code, name: $name}')" | jq -e '{id, code, name}'
```

`201 Created` 응답의 `id`를 사용자에게 부여합니다. 서비스 계정의 `scopes`는 `ports.report`처럼 코어의 활성 서비스 계정 권한 카탈로그에 있는 값을 사용합니다.

## 2. 사용자에게 부여하고 확인하기

```zsh
read -r 'USER_ID?권한을 받을 사용자 ID: '
read -r 'PERMISSION_ID?권한 목록 또는 등록 응답의 id: '
USER_URL="${CORE_URL%/}/admin/users/$USER_ID"

curl -fsS -X PUT "$USER_URL/permissions/$PERMISSION_ID" \
  -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN") --json '{"effect":"ALLOW"}' \
  -o /dev/null -w 'HTTP %{http_code}\n'
curl -fsS "$USER_URL/effective-permissions" -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN") | jq
```

부여 성공은 `204`입니다. 조회 응답에서 같은 `id`의 `effect: ALLOW`, `source: USER`를 확인하세요. `ROLE`은 역할로 받은 권한이며 사용자에게 직접 지정한 `DENY`가 우선합니다. `nextAfterId`가 있으면 조회 URL에 `?afterId=해당숫자`를 붙여 계속 확인하세요.
