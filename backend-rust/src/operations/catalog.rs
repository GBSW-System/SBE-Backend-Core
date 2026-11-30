//! 서비스의 등록 정보, 의존 서비스, 계정, 점검 일정과 설정 스키마를 리비전 단위로 관리한다.

use super::*;

/// 커서보다 ID가 작은 서비스의 코드·상태·생명주기 리비전을 최신 ID부터 페이지로 읽는다.
pub(super) async fn list_services(
    a: &mut Access<'_>,
    q: PageRequest,
) -> Result<ServicePage, Status> {
    let rows = sqlx::query(
        "SELECT id,code,name,description,status::text,lifecycle_revision FROM services
        WHERE ($1::bigint IS NULL OR id<$1) ORDER BY id DESC LIMIT 21",
    )
    .bind(before(q.before_id)?)
    .map(|r: sqlx::postgres::PgRow| Service {
        id: r.get(0),
        code: r.get(1),
        name: r.get(2),
        description: r.get(3),
        status: r.get(4),
        revision: r.get(5),
    })
    .fetch_all(&mut *a.tx)
    .await
    .map_err(db_error)?;
    let (services, next_before_id) = page(rows, |x| x.id);
    Ok(ServicePage {
        services,
        next_before_id,
    })
}

/// 서비스 행을 잠그고 기대 리비전을 비교한 뒤 이름·설명, 새 리비전과 감사 기록을 함께 저장한다.
pub(super) async fn update_metadata(
    a: &mut Access<'_>,
    q: MetadataChange,
) -> Result<Revision, Status> {
    if !label(&q.name, 100)
        || q.description
            .as_ref()
            .is_some_and(|s| s.chars().count() > 2000 || s.contains('\0'))
    {
        return Err(invalid());
    }
    let (_, old) = lock_service(&mut a.tx, q.service_id).await?;
    if old != expected(q.expected_revision)? {
        return Err(conflict());
    }
    let revision=sqlx::query_scalar("UPDATE services SET name=$2,description=$3,lifecycle_revision=lifecycle_revision+1 WHERE id=$1 RETURNING lifecycle_revision")
        .bind(q.service_id).bind(&q.name).bind(q.description).fetch_one(&mut *a.tx).await.map_err(db_error)?;
    a.audit(
        q.service_id,
        "service.metadata_changed",
        json!({"revision":revision}),
    )
    .await?;
    Ok(Revision {
        id: q.service_id,
        revision,
    })
}

/// 필수 의존 목록을 교체한다. 그래프 잠금 아래에서 자기 참조·순환과 활성 서비스가 비활성 서비스에 의존하는 경우를 거부한다.
pub(super) async fn set_dependencies(
    a: &mut Access<'_>,
    mut q: DependencyChange,
) -> Result<Revision, Status> {
    if q.required_service_ids.len() > 64
        || q.required_service_ids
            .iter()
            .any(|id| *id <= 0 || *id == q.service_id)
    {
        return Err(invalid());
    }
    q.required_service_ids.sort_unstable();
    q.required_service_ids.dedup();
    // 같은 그래프 잠금을 활성화·비활성화 경로와 공유한다.
    sqlx::query("SELECT pg_advisory_xact_lock(1935828325,1)")
        .execute(&mut *a.tx)
        .await
        .map_err(db_error)?;
    let (status, old) = lock_service(&mut a.tx, q.service_id).await?;
    if old != expected(q.expected_revision)? {
        return Err(conflict());
    }
    let deps: Vec<(i64, bool)> = sqlx::query_as(
        "SELECT id,status='ACTIVE' FROM services WHERE id=ANY($1) ORDER BY id FOR SHARE",
    )
    .bind(&q.required_service_ids)
    .fetch_all(&mut *a.tx)
    .await
    .map_err(db_error)?;
    if deps.len() != q.required_service_ids.len() {
        return Err(missing());
    }
    if status == "ACTIVE" && deps.iter().any(|(_, active)| !active) {
        return Err(Status::failed_precondition(
            "필수 서비스가 비활성 상태입니다.",
        ));
    }
    // 새 의존 서비스 중 하나를 출발점으로 기존 필수 간선을 따라가 자신에게 돌아오면 순환이다.
    let cyclic: bool = sqlx::query_scalar(
        "WITH RECURSIVE reachable(id) AS (
        SELECT unnest($2::bigint[]) UNION SELECT d.dependency_id FROM service_dependencies d
        JOIN reachable r ON d.service_id=r.id WHERE d.is_required)
        SELECT EXISTS (SELECT FROM reachable WHERE id=$1)",
    )
    .bind(q.service_id)
    .bind(&q.required_service_ids)
    .fetch_one(&mut *a.tx)
    .await
    .map_err(db_error)?;
    if cyclic {
        return Err(Status::failed_precondition("순환 의존 관계입니다."));
    }
    sqlx::query("DELETE FROM service_dependencies WHERE service_id=$1 AND is_required AND NOT(dependency_id=ANY($2))")
        .bind(q.service_id).bind(&q.required_service_ids).execute(&mut *a.tx).await.map_err(db_error)?;
    sqlx::query(
        "INSERT INTO service_dependencies(service_id,dependency_id) SELECT $1,unnest($2::bigint[])
        ON CONFLICT(service_id,dependency_id) DO UPDATE SET is_required=TRUE",
    )
    .bind(q.service_id)
    .bind(&q.required_service_ids)
    .execute(&mut *a.tx)
    .await
    .map_err(db_error)?;
    let revision=sqlx::query_scalar("UPDATE services SET lifecycle_revision=lifecycle_revision+1 WHERE id=$1 RETURNING lifecycle_revision")
        .bind(q.service_id).fetch_one(&mut *a.tx).await.map_err(db_error)?;
    a.audit(
        q.service_id,
        "service.dependencies_changed",
        json!({"revision":revision,"requiredServiceIds":q.required_service_ids}),
    )
    .await?;
    Ok(Revision {
        id: q.service_id,
        revision,
    })
}

/// 서비스별 계정과 해당 계정에 부여된 호출 범위를 읽고 다음 페이지 커서를 계산한다.
pub(super) async fn list_accounts(
    a: &mut Access<'_>,
    q: ServicePageRequest,
) -> Result<AccountPage, Status> {
    service(&mut a.tx, q.service_id).await?;
    let rows=sqlx::query("SELECT a.id,a.name,a.status::text,a.credential_revision,floor(extract(epoch from a.created_at))::bigint,
       ARRAY(SELECT substr(p.code,length('service-account.')+1) FROM service_account_permissions ap JOIN permissions p ON p.id=ap.permission_id
           WHERE ap.service_account_id=a.id AND p.code LIKE 'service-account.%' AND p.service_id IS NULL AND p.is_system AND p.is_active ORDER BY p.code)
       FROM service_accounts a WHERE a.service_id=$1 AND ($2::bigint IS NULL OR a.id<$2) ORDER BY a.id DESC LIMIT 21")
       .bind(q.service_id).bind(before(q.before_id)?).map(|r:sqlx::postgres::PgRow|Account{id:r.get(0),name:r.get(1),status:r.get(2),revision:r.get(3),created_at:r.get(4),scopes:r.get(5)})
       .fetch_all(&mut *a.tx).await.map_err(db_error)?;
    let (accounts, next_before_id) = page(rows, |x| x.id);
    Ok(AccountPage {
        accounts,
        next_before_id,
    })
}

/// 서비스 소유 계정을 잠그고 활성 상태와 기대 자격 리비전을 만족하는지 확인한다.
async fn active_account(
    a: &mut Access<'_>,
    service_id: i64,
    account_id: i64,
    expected_revision: Option<i64>,
) -> Result<(), Status> {
    let (service_status, _) = lock_service(&mut a.tx, service_id).await?;
    let (status,old):(String,i64)=sqlx::query_as("SELECT status::text,credential_revision FROM service_accounts WHERE id=$1 AND service_id=$2 FOR UPDATE")
        .bind(positive(account_id)?).bind(service_id).fetch_optional(&mut *a.tx).await.map_err(db_error)?.ok_or_else(missing)?;
    if old != expected(expected_revision)? {
        return Err(conflict());
    }
    if status != "ACTIVE" || service_status != "ACTIVE" {
        return Err(Status::failed_precondition(
            "활성 서비스와 계정이 필요합니다.",
        ));
    }
    Ok(())
}

/// 등록된 시스템 범위만 사용해 계정의 범위를 교체하고 자격 리비전과 감사 이력을 갱신한다.
pub(super) async fn set_account_scopes(
    a: &mut Access<'_>,
    mut q: AccountScopeChange,
) -> Result<Revision, Status> {
    let allowed = crate::school_services::SCOPES;
    if q.scopes.len() > allowed.len() || q.scopes.iter().any(|s| !allowed.contains(&s.as_str())) {
        return Err(invalid());
    }
    q.scopes.sort();
    q.scopes.dedup();
    active_account(a, q.service_id, q.account_id, q.expected_revision).await?;
    let codes: Vec<_> = q
        .scopes
        .iter()
        .map(|s| format!("service-account.{s}"))
        .collect();
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM permissions WHERE code=ANY($1) AND service_id IS NULL AND is_system AND is_active ORDER BY id FOR SHARE")
        .bind(&codes).fetch_all(&mut *a.tx).await.map_err(db_error)?;
    if ids.len() != codes.len() {
        return Err(Status::failed_precondition(
            "사용할 수 없는 서비스 권한입니다.",
        ));
    }
    sqlx::query("DELETE FROM service_account_permissions g USING permissions p WHERE g.service_account_id=$1
        AND g.permission_id=p.id AND p.service_id IS NULL AND p.is_system AND p.code LIKE 'service-account.%' AND NOT(p.id=ANY($2))")
       .bind(q.account_id).bind(&ids).execute(&mut *a.tx).await.map_err(db_error)?;
    sqlx::query("INSERT INTO service_account_permissions(service_account_id,permission_id) SELECT $1,unnest($2::bigint[]) ON CONFLICT DO NOTHING")
       .bind(q.account_id).bind(&ids).execute(&mut *a.tx).await.map_err(db_error)?;
    let revision=sqlx::query_scalar("UPDATE service_accounts SET credential_revision=credential_revision+1 WHERE id=$1 RETURNING credential_revision")
       .bind(q.account_id).fetch_one(&mut *a.tx).await.map_err(db_error)?;
    a.audit(
        q.service_id,
        "service.account_scopes_changed",
        json!({"accountId":q.account_id,"scopes":q.scopes,"revision":revision}),
    )
    .await?;
    Ok(Revision {
        id: q.account_id,
        revision,
    })
}

/// 새 토큰을 발급해 해시만 저장하고 자격 리비전을 증가시킨다. 평문 토큰은 발급 응답으로 전달한다.
pub(super) async fn rotate_account(
    a: &mut Access<'_>,
    q: RotationRequest,
) -> Result<Credential, Status> {
    active_account(a, q.service_id, q.account_id, q.expected_revision).await?;
    let (access_token, digest) = crate::school_services::new_credential()?;
    let revision=sqlx::query_scalar("UPDATE service_accounts SET token_hash=$2,credential_revision=credential_revision+1 WHERE id=$1 RETURNING credential_revision")
        .bind(q.account_id).bind(digest.as_slice()).fetch_one(&mut *a.tx).await.map_err(db_error)?;
    a.audit(
        q.service_id,
        "service.account_rotated",
        json!({"accountId":q.account_id,"revision":revision}),
    )
    .await?;
    Ok(Credential {
        account_id: q.account_id,
        access_token,
        revision,
    })
}

/// 서비스의 점검 기간·사유·상태·리비전을 ID 역순으로 조회한다.
pub(super) async fn list_maintenance(
    a: &mut Access<'_>,
    q: ServicePageRequest,
) -> Result<MaintenancePage, Status> {
    service(&mut a.tx, q.service_id).await?;
    let rows=sqlx::query("SELECT id,floor(extract(epoch from start_time))::bigint,floor(extract(epoch from end_time))::bigint,cause,status::text,revision
        FROM maintenance_windows WHERE service_id=$1 AND ($2::bigint IS NULL OR id<$2) ORDER BY id DESC LIMIT 21")
        .bind(q.service_id).bind(before(q.before_id)?).map(|r:sqlx::postgres::PgRow|Maintenance{id:r.get(0),start_at:r.get(1),end_at:r.get(2),reason:r.get(3),status:r.get(4),revision:r.get(5)})
        .fetch_all(&mut *a.tx).await.map_err(db_error)?;
    let (windows, next_before_id) = page(rows, |x| x.id);
    Ok(MaintenancePage {
        windows,
        next_before_id,
    })
}

/// 종료 시각이 남아 있고 기존 유효한 점검과 겹치지 않는 일정을 등록한다. 최초 리비전과 일정 ID를 반환한다.
pub(super) async fn schedule_maintenance(
    a: &mut Access<'_>,
    q: MaintenanceRequest,
) -> Result<Revision, Status> {
    let start = unix(q.start_at.ok_or_else(invalid)?)?;
    let end = unix(q.end_at.ok_or_else(invalid)?)?;
    if end <= start || !label(&q.reason, 2000) {
        return Err(invalid());
    }
    lock_service(&mut a.tx, q.service_id).await?;
    let id=sqlx::query_scalar("INSERT INTO maintenance_windows(service_id,start_time,end_time,cause)
       SELECT $1,$2,$3,$4 WHERE $3>clock_timestamp() AND NOT EXISTS(SELECT FROM maintenance_windows
       WHERE service_id=$1 AND status IN ('SCHEDULED','RUNNING') AND start_time<$3 AND end_time>$2) RETURNING id")
       .bind(q.service_id).bind(start).bind(end).bind(q.reason).fetch_optional(&mut *a.tx).await.map_err(db_error)?
       .ok_or_else(||Status::failed_precondition("이미 종료됐거나 다른 점검과 겹치는 시간입니다."))?;
    a.audit(
        q.service_id,
        "service.maintenance_scheduled",
        json!({"windowId":id,"revision":1}),
    )
    .await?;
    Ok(Revision { id, revision: 1 })
}

/// 점검 행을 잠가 리비전과 상태 전이를 확인한다. 시작 요청은 실제 점검 시간 안에서만 허용한다.
pub(super) async fn change_maintenance(
    a: &mut Access<'_>,
    q: MaintenanceState,
) -> Result<Revision, Status> {
    service(&mut a.tx, q.service_id).await?;
    let (status,old,can_start):(String,i64,bool)=sqlx::query_as("SELECT status::text,revision,clock_timestamp()>=start_time AND clock_timestamp()<end_time FROM maintenance_windows WHERE service_id=$1 AND id=$2 FOR UPDATE")
        .bind(q.service_id).bind(positive(q.window_id)?).fetch_optional(&mut *a.tx).await.map_err(db_error)?.ok_or_else(missing)?;
    if old != expected(q.expected_revision)? {
        return Err(conflict());
    }
    if !matches!(q.status.as_str(), "RUNNING" | "CANCELLED" | "COMPLETED") {
        return Err(invalid());
    }
    if !matches!(
        (status.as_str(), q.status.as_str()),
        ("SCHEDULED", "RUNNING" | "CANCELLED") | ("RUNNING", "COMPLETED" | "CANCELLED")
    ) || (q.status == "RUNNING" && !can_start)
    {
        return Err(Status::failed_precondition(
            "허용되지 않는 점검 상태 전환입니다.",
        ));
    }
    let revision=sqlx::query_scalar("UPDATE maintenance_windows SET status=$2::maintenance_windows_status_type,revision=revision+1 WHERE id=$1 RETURNING revision")
        .bind(q.window_id).bind(&q.status).fetch_one(&mut *a.tx).await.map_err(db_error)?;
    a.audit(
        q.service_id,
        "service.maintenance_changed",
        json!({"windowId":q.window_id,"status":q.status,"revision":revision}),
    )
    .await?;
    Ok(Revision {
        id: q.window_id,
        revision,
    })
}

/// 서비스 활성 여부, 비활성 필수 의존 서비스 목록, 개별·공통 점검 여부를 조합해 준비 상태를 계산한다.
pub(super) async fn get_readiness(
    a: &mut Access<'_>,
    q: ServiceKey,
) -> Result<CatalogReadiness, Status> {
    let (service_status,inactive_dependencies,under_maintenance):(String,Vec<i64>,bool)=sqlx::query_as("SELECT s.status::text,
        ARRAY(SELECT d.dependency_id FROM service_dependencies d JOIN services r ON r.id=d.dependency_id WHERE d.service_id=s.id AND d.is_required AND r.status<>'ACTIVE' ORDER BY d.dependency_id),
        EXISTS(SELECT FROM maintenance_windows m WHERE (m.service_id=s.id OR m.service_id IS NULL) AND (m.status='RUNNING' OR (m.status='SCHEDULED' AND now()>=m.start_time AND now()<m.end_time)))
        FROM services s WHERE s.id=$1").bind(positive(q.service_id)?).fetch_optional(&mut *a.tx).await.map_err(db_error)?.ok_or_else(missing)?;
    let catalog_ready =
        service_status == "ACTIVE" && inactive_dependencies.is_empty() && !under_maintenance;
    Ok(CatalogReadiness {
        service_id: q.service_id,
        service_status,
        catalog_ready,
        inactive_dependencies,
        under_maintenance,
    })
}

/// 서비스의 설정 스키마 JSON과 그 스키마의 현재 리비전을 읽는다.
pub(super) async fn get_schema(a: &mut Access<'_>, q: ServiceKey) -> Result<ConfigSchema, Status> {
    let (revision, schema_json) = sqlx::query_as(
        "SELECT schema_revision,configuration_schema::text FROM services WHERE id=$1",
    )
    .bind(positive(q.service_id)?)
    .fetch_optional(&mut *a.tx)
    .await
    .map_err(db_error)?
    .ok_or_else(missing)?;
    Ok(ConfigSchema {
        revision,
        schema_json,
    })
}

/// 바이트 길이 제한을 검사한 뒤 입력 JSON이 객체일 때만 파싱한 값을 반환한다.
fn object(raw: &str, max: usize) -> Result<Value, Status> {
    if raw.len() > max {
        return Err(invalid());
    }
    let v: Value = serde_json::from_str(raw).map_err(|_| invalid())?;
    if !v.is_object() {
        return Err(invalid());
    }
    Ok(v)
}
/// 대상 서비스 행을 잠가 스키마 리비전을 확인하고 현재 설정과의 호환성을 검사한 뒤 변경 이력을 남긴다.
pub(super) async fn set_schema(a: &mut Access<'_>, q: SchemaChange) -> Result<Revision, Status> {
    let schema = q
        .schema_json
        .as_deref()
        .map(|s| object(s, 65536))
        .transpose()?;
    let (old,config):(i64,Value)=sqlx::query_as("SELECT schema_revision,COALESCE(configuration,'{}'::jsonb) FROM services WHERE id=$1 FOR UPDATE")
        .bind(positive(q.service_id)?).fetch_optional(&mut *a.tx).await.map_err(db_error)?.ok_or_else(missing)?;
    if old != expected(q.expected_revision)? {
        return Err(conflict());
    }
    if let Some(s) = &schema {
        let supported: bool = sqlx::query_scalar("SELECT sbe_supported_config_schema($1)")
            .bind(s)
            .fetch_one(&mut *a.tx)
            .await
            .map_err(db_error)?;
        if !supported {
            return Err(Status::invalid_argument("지원하지 않는 설정 스키마입니다."));
        }
        let valid: bool = sqlx::query_scalar("SELECT sbe_matches_config_schema($1,$2)")
            .bind(s)
            .bind(config)
            .fetch_one(&mut *a.tx)
            .await
            .map_err(db_error)?;
        if !valid {
            return Err(Status::failed_precondition(
                "현재 설정이 새 스키마와 일치하지 않습니다.",
            ));
        }
    }
    let revision=sqlx::query_scalar("UPDATE services SET configuration_schema=$2,schema_revision=schema_revision+1 WHERE id=$1 RETURNING schema_revision")
       .bind(q.service_id).bind(schema).fetch_one(&mut *a.tx).await.map_err(db_error)?;
    a.audit(
        q.service_id,
        "service.schema_changed",
        json!({"revision":revision}),
    )
    .await?;
    Ok(Revision {
        id: q.service_id,
        revision,
    })
}
/// 저장 후보를 현재 서비스 스키마로 검증한다. 이 호출은 설정값이나 리비전을 변경하지 않는다.
pub(super) async fn validate_configuration(
    a: &mut Access<'_>,
    q: ValidationRequest,
) -> Result<Validation, Status> {
    if q.configuration_json.len() > 1_048_576 {
        return Err(invalid());
    }
    let config: Value = serde_json::from_str(&q.configuration_json).map_err(|_| invalid())?;
    let(valid,schema_revision)=sqlx::query_as("SELECT COALESCE(sbe_matches_config_schema(configuration_schema,$2),true),schema_revision FROM services WHERE id=$1")
      .bind(positive(q.service_id)?).bind(config).fetch_optional(&mut *a.tx).await.map_err(db_error)?.ok_or_else(missing)?;
    Ok(Validation {
        valid,
        schema_revision,
    })
}

/// 대상 서비스의 플래그 코드·표시명·활성 상태와 리비전을 한 페이지로 읽는다.
pub(super) async fn list_flags(
    a: &mut Access<'_>,
    q: ServicePageRequest,
) -> Result<FlagPage, Status> {
    let id = a.service.unwrap_or(q.service_id);
    service(&mut a.tx, id).await?;
    let rows=sqlx::query("SELECT id,code,name,is_enabled,revision FROM feature_flags WHERE service_id=$1 AND ($2::bigint IS NULL OR id<$2) ORDER BY id DESC LIMIT 21")
      .bind(id).bind(before(q.before_id)?).map(|r:sqlx::postgres::PgRow|Flag{id:r.get(0),code:r.get(1),name:r.get(2),enabled:r.get(3),revision:r.get(4)})
      .fetch_all(&mut *a.tx).await.map_err(db_error)?;
    let (features, next_before_id) = page(rows, |x| x.id);
    Ok(FlagPage {
        features,
        next_before_id,
    })
}

/// 기대 리비전 0이면 새 플래그를 생성하고 기존 항목이면 현재 리비전이 일치할 때만 갱신한다.
pub(super) async fn set_flag(a: &mut Access<'_>, q: FlagChange) -> Result<Revision, Status> {
    if q.code.is_empty()
        || q.code.len() > 128
        || !q.code.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
        })
        || !label(&q.name, 100)
    {
        return Err(invalid());
    }
    let expected = expected(q.expected_revision)?;
    let enabled = q.enabled.ok_or_else(invalid)?;
    lock_service(&mut a.tx, q.service_id).await?;
    let row: Option<(i64, i64)> = sqlx::query_as(
        "SELECT id,revision FROM feature_flags WHERE service_id=$1 AND code=$2 FOR UPDATE",
    )
    .bind(q.service_id)
    .bind(&q.code)
    .fetch_optional(&mut *a.tx)
    .await
    .map_err(db_error)?;
    let (id,revision)=match row{
        Some((id,old)) if old==expected=>sqlx::query_as("UPDATE feature_flags SET name=$2,is_enabled=$3,updated_by=$4,revision=revision+1 WHERE id=$1 RETURNING id,revision")
           .bind(id).bind(q.name).bind(enabled).bind(a.actor).fetch_one(&mut *a.tx).await.map_err(db_error)?,
        None if expected==0=>sqlx::query_as("INSERT INTO feature_flags(service_id,code,name,is_enabled,updated_by) VALUES ($1,$2,$3,$4,$5) RETURNING id,revision")
           .bind(q.service_id).bind(&q.code).bind(q.name).bind(enabled).bind(a.actor).fetch_one(&mut *a.tx).await.map_err(db_error)?,
        _=>return Err(conflict()),
    };
    a.audit(
        q.service_id,
        "service.flag_changed",
        json!({"code":q.code,"revision":revision,"enabled":enabled}),
    )
    .await?;
    Ok(Revision { id, revision })
}
