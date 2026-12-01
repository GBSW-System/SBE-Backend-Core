## Check Using Ports

```zsh
read -r 'CORE_URL?코어 API 주소 (예: http://127.0.0.1:8080/api/sbe): '
read -rs 'ADMIN_TOKEN?관리자 accessToken (core.ops.read): '; echo
curl -fsS "${CORE_URL%/}/admin/ops/ports" -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN") | jq
```

---

## Checking Using Permissions

```zsh
read -r 'CORE_URL?코어 API 주소 (예: http://127.0.0.1:8080/api/sbe): '
read -r 'PROJECT_ID?서비스 ID: '
read -rs 'ADMIN_TOKEN?관리자 accessToken (core.access.manage): '; echo
curl -fsS "${CORE_URL%/}/admin/services/$PROJECT_ID/permissions" -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN") | jq
```

최대 20개씩 조회합니다. 다음 페이지가 있으면 URL 끝에 `?afterId=<nextAfterId 값>`을 붙입니다.

---

## Service Accounts

계정과 권한을 조회한 뒤, 같은 터미널에서 필요한 작업만 실행합니다.

```zsh
read -r 'CORE_URL?코어 API 주소 (예: http://127.0.0.1:8080/api/sbe): '
read -r 'PROJECT_ID?서비스 ID: '
read -rs 'ADMIN_TOKEN?관리자 accessToken (core.services.manage): '; echo
ACCOUNTS="${CORE_URL%/}/admin/services/$PROJECT_ID/accounts"
curl -fsS "$ACCOUNTS" -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN") | jq
```

`items`에서 대상 계정의 `id`, `revision`, `scopes`를 확인합니다. 다음 페이지는 `?beforeId=<nextBeforeId 값>`으로 조회합니다.

### 권한 변경

`scopes`는 전체 목록을 교체합니다. 유지할 권한까지 JSON 배열로 입력하세요.

```zsh
read -r 'ACCOUNT_ID?서비스 계정 ID: '
read -r 'REV?계정의 최신 revision: '
read -r 'SCOPES?변경 후 전체 목록 (예: ["ports.report","meals.manage"]): '
curl -fsS -X PUT "$ACCOUNTS/$ACCOUNT_ID/scopes" -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN") \
  --json "$(jq -n --argjson r "$REV" --argjson s "$SCOPES" '{expectedRevision:$r, scopes:$s}')" | jq
```

### 토큰 교체

교체 즉시 기존 토큰은 만료됩니다. 새 토큰이 담긴 응답은 현재 사용자만 읽을 수 있는 임시 파일에 저장합니다.

```zsh
read -r 'ACCOUNT_ID?서비스 계정 ID: '
read -r 'REV?계정의 최신 revision: '
TOKEN_FILE=$(mktemp) && curl -fsS -o "$TOKEN_FILE" -X POST "$ACCOUNTS/$ACCOUNT_ID/rotate" \
  -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN") --json "$(jq -n --argjson r "$REV" '{expectedRevision:$r}')" && echo "응답 파일: $TOKEN_FILE"
```

응답의 `accessToken`을 해당 계정을 쓰는 각 인스턴스의 `.env`에 `SBE_SERVICE_TOKEN`으로 교체하고 재시작합니다. 적용 후 `rm "$TOKEN_FILE"`로 임시 파일을 삭제합니다.

### 계정 폐기

사용이 끝난 계정만 선택합니다. 성공 응답은 `204`이며 해당 계정의 토큰은 즉시 만료됩니다.

```zsh
read -r 'ACCOUNT_ID?폐기할 서비스 계정 ID: '
curl -fsS -o /dev/null -w '%{http_code}\n' -X DELETE "$ACCOUNTS/$ACCOUNT_ID" -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN")
```
