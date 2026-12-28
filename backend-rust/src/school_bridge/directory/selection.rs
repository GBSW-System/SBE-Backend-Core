//! 고정 명단은 생성 시점에, 동기화 그룹은 조회 시점에 확정한다. 제외와 현재 접근 제한은 항상 적용한다.
use super::*;

async fn page(
    db: &mut PgConnection,
    service: i64,
    id: Uuid,
    after: i64,
    limit: i64,
    viewer: Option<i64>,
) -> Result<DirectoryUsers, Status> {
    let result: Vec<(bool, Option<i64>, Option<String>)> = sqlx::query_as(include_str!("read.sql"))
        .bind(id)
        .bind(service)
        .bind(after)
        .bind(limit + 1)
        .bind(viewer)
        .fetch_all(db)
        .await
        .map_err(db_error)?;
    if !result.first().ok_or_else(missing)?.0 {
        return Err(denied());
    }
    let rows = result
        .into_iter()
        .filter_map(|(_, id, name)| id.zip(name))
        .collect();
    Ok(users(rows, limit, Some(id)))
}

pub(in crate::school_bridge) async fn create_directory_selection(
    api: &SchoolBridge,
    request: Request<DirectorySelection>,
) -> Reply<DirectoryUsers> {
    let (metadata, _, r) = request.into_parts();
    let (mut tx, actor) = delegated(api, &metadata, r.token, "groups.teach").await?;
    let limit = page_size(0, r.limit)?;
    if !matches!(r.mode.as_str(), "SNAPSHOT" | "SYNC")
        || (r.group_ids.is_empty() && r.user_ids.is_empty())
    {
        return Err(invalid());
    }
    let id = Uuid::new_v4();
    sqlx::query(include_str!("create.sql"))
        .bind(actor.user_id)
        .bind(actor.service_id)
        .bind(ids(r.group_ids, 100)?)
        .bind(ids(r.user_ids, 500)?)
        .bind(ids(r.exclude_user_ids, 500)?)
        .bind(r.mode)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(denied)?;
    let result = page(&mut tx, actor.service_id, id, 0, limit, None).await?;
    audit_service_read(
        &mut tx,
        telemetry::request_id(&metadata),
        &bearer_hash(&metadata)?,
        "directory.selection_created",
        &id.to_string(),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(Response::new(result))
}

pub(in crate::school_bridge) async fn read_directory_selection(
    api: &SchoolBridge,
    request: Request<DirectoryRead>,
) -> Reply<DirectoryUsers> {
    let hash = bearer_hash(request.metadata())?;
    let rid = telemetry::request_id(request.metadata());
    let mut tx = api.begin().await?;
    let r = request.into_inner();
    // 위임 경로는 서비스 계정과 원 세션을 함께 검증한다. 검증에 실패해도 동기화 경로로 재시도하지 않는다.
    let (service, viewer) = match r.token {
        None => (require_service(&mut tx, &hash, "groups.teach").await?, None),
        Some(token) => {
            let subject = delegation::resolve(
                &mut tx,
                &hash,
                rid,
                &ResolveRequest {
                    token,
                    scope: "groups.teach".into(),
                    ..Default::default()
                },
            )
            .await?;
            (subject.service_id, Some(subject.user_id))
        }
    };
    let id = Uuid::parse_str(&r.selection_id).map_err(|_| invalid())?;
    let result = page(
        &mut tx,
        service,
        id,
        r.after_id,
        page_size(r.after_id, r.limit)?,
        viewer,
    )
    .await?;
    audit_service_read(
        &mut tx,
        rid,
        &hash,
        "directory.selection_read",
        &id.to_string(),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(Response::new(result))
}

pub(in crate::school_bridge) async fn my_directory_selections(
    api: &SchoolBridge,
    request: Request<DirectorySelf>,
) -> Reply<DirectoryMatches> {
    let (metadata, _, r) = request.into_parts();
    let (mut tx, actor) = delegated(api, &metadata, r.token, "groups.self").await?;
    let matches: Vec<Uuid> = sqlx::query_scalar(include_str!("mine.sql"))
        .bind(actor.service_id)
        .bind(actor.user_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Response::new(DirectoryMatches {
        selection_ids: matches.into_iter().map(|id| id.to_string()).collect(),
    }))
}
